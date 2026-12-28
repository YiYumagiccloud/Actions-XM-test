//! The limit of the frame rate. The game itself knows only 60 frames per second (and 30 for some films), and waits for each one from
//! the end of the last wait, so every late frame moves the ones after it. Here any rate is possible, the one of the display by
//! itself, and frames begin on an even beat.
use std::{
    cell::RefCell,
    sync::atomic::{AtomicU32, Ordering::Relaxed},
    time::{Duration, Instant},
};

use elden_common::{
    config::Kind,
    hook::{self, Registers},
    log, module,
    pattern::Pattern,
};
use ersf_core::limit::{Beat, Early, real_rate};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, RECT},
        Graphics::Gdi::{
            DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFOEXW,
            MonitorFromWindow,
        },
        System::Threading::GetCurrentProcessId,
        UI::WindowsAndMessaging::{EnumWindows, GetClientRect, GetWindowThreadProcessId, IsWindowVisible},
    },
    core::{BOOL, PCWSTR},
};

use crate::settings::LIMIT;

/// In the flipper: which rate the game wants. 2 and 5 are 60, what it runs with.
const RATE: usize = 0x0C;
const SIXTY: [u32; 2] = [2, 5];
/// It wants 30 for the next frame.
const SLOW: usize = 0x16;
/// How many seconds a frame lasts.
const TIME: usize = 0x1C;

/// In full screen the game asks for a display mode with 60 pictures per second. Other mods look for these two instructions and
/// complain when they are gone, so they stay, and what they wrote is replaced right after them.
const MODE: &str = "C7 45 EF 3C 00 00 00 C7 45 F3 01 00 00 00";
const MODE_LEN: usize = 14;
/// Where they write to, from rbp.
const MODE_RATE: u64 = 0x11;

pub const GAME: usize = 0;
pub const DISPLAY: usize = 1;

/// Pictures per second of the display that shows the game, 0 as long as nobody knows.
static SHOWN: AtomicU32 = AtomicU32::new(0);

struct Pace {
    begin: Instant,
    beat: Beat,
    early: Early,
}

thread_local! {
    static PACE: RefCell<Pace> = RefCell::new(Pace { begin: Instant::now(), beat: Beat::default(), early: Early::new() });
}

unsafe extern "system" fn any_rate(registers: &mut Registers) {
    if LIMIT.index() != GAME {
        // SAFETY: the display mode in the game's frame, which it has just begun to fill in. 0 leaves the choice to the system.
        unsafe { ((registers.rbp - MODE_RATE) as *mut u32).write_unaligned(0) };
    }
}

pub fn start() {
    if let [at] = Pattern::new(MODE).find_all(module::game())[..] {
        // SAFETY: whole instructions follow there, and nothing jumps between them.
        if let Err(e) = unsafe { hook::place(at + MODE_LEN, any_rate) } {
            log!("full screen stays at 60 pictures per second: {e}");
        }
    }
    std::thread::spawn(|| {
        loop {
            if LIMIT.index() == DISPLAY {
                let rate = display();
                if SHOWN.swap(rate, Relaxed) != rate {
                    log!("the display shows {rate} pictures per second");
                }
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    });
}

/// How long a frame lasts. None: as the game does it.
///
/// # Safety
/// The living flipper.
pub unsafe fn time(flipper: *const u8) -> Option<Duration> {
    // SAFETY: as promised.
    let (wanted, slow) = unsafe { (flipper.add(RATE).cast::<u32>().read(), *flipper.add(SLOW) != 0) };
    if slow || !SIXTY.contains(&wanted) {
        return None;
    }
    let rate = match LIMIT.index() {
        GAME => return None,
        DISPLAY => real_rate(SHOWN.load(Relaxed)),
        i => match LIMIT.kind {
            Kind::Choice(rates) => rates[i].0.parse().unwrap_or(0.0),
            _ => return None,
        },
    };
    (rate >= 24.0).then(|| Duration::from_secs_f64(1.0 / rate))
}

/// Waits until the next frame is meant to begin.
pub fn wait(time: Duration) {
    PACE.with_borrow_mut(|pace| {
        let next = pace.begin + pace.beat.next(pace.begin.elapsed(), time);
        loop {
            let left = next.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            match pace.early.sleep(left) {
                Some(long) => {
                    let begin = Instant::now();
                    std::thread::sleep(long);
                    pace.early.slept(long, begin.elapsed());
                }
                None => std::hint::spin_loop(),
            }
        }
    });
}

/// Tells the game how long its frames are.
///
/// # Safety
/// The living flipper.
pub unsafe fn tell(flipper: *mut u8, time: Duration) {
    // SAFETY: as promised.
    unsafe { flipper.add(TIME).cast::<f32>().write(time.as_secs_f32()) };
}

/// This frame wasn't waited for.
pub fn forget() {
    PACE.with_borrow_mut(|pace| pace.beat.forget());
}

fn display() -> u32 {
    struct Largest(HWND, i64);
    unsafe extern "system" fn look(window: HWND, largest: LPARAM) -> BOOL {
        // SAFETY: plain calls with the window that the system hands over, and the struct from below.
        unsafe {
            let largest = &mut *(largest.0 as *mut Largest);
            let (mut owner, mut area) = (0, RECT::default());
            GetWindowThreadProcessId(window, Some(&mut owner));
            if owner == GetCurrentProcessId() && IsWindowVisible(window).as_bool() && GetClientRect(window, &mut area).is_ok() {
                let size = i64::from(area.right) * i64::from(area.bottom);
                if size > largest.1 {
                    *largest = Largest(window, size);
                }
            }
        }
        true.into()
    }
    let mut largest = Largest(HWND::default(), 0);
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    let mut mode = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
    // SAFETY: plain calls; both structs say how large they are.
    unsafe {
        let _ = EnumWindows(Some(look), LPARAM(&raw mut largest as isize));
        let known = largest.1 > 0 && GetMonitorInfoW(MonitorFromWindow(largest.0, MONITOR_DEFAULTTONEAREST), &mut info.monitorInfo).as_bool();
        let name = if known { PCWSTR(info.szDevice.as_ptr()) } else { PCWSTR::null() };
        if EnumDisplaySettingsW(name, ENUM_CURRENT_SETTINGS, &mut mode).as_bool() { mode.dmDisplayFrequency } else { 0 }
    }
}
