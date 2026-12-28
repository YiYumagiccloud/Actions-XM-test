//! Whenever Windows reports that a device came or went, a keyboard or a headset too, the game searches for controllers: on the main
//! thread, once for each of its four players, and for a new device it also goes through the list of all devices of the computer to see
//! whether it is one for Xbox. That is a freeze of up to a second. Here the search runs beside the game. Only when the controllers
//! really are others than before, the game hears of it, and gets the result at once.
use std::{
    ffi::c_void,
    mem::transmute,
    ptr::null_mut,
    sync::{
        Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicUsize, Ordering::*},
    },
    time::Instant,
};

use elden_common::{hook, log, pattern::{find_function, relative}};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        System::{
            Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize},
            LibraryLoader::{GetModuleHandleW, GetProcAddress},
        },
        UI::WindowsAndMessaging::{SMTO_NORMAL, SendMessageTimeoutW, WM_DEVICECHANGE},
    },
    core::{GUID, s, w},
};

use crate::settings::DEVICES;

/// `void search(InputManager *manager)`: forgets the list of controllers and asks DirectInput for a new one.
const CODE: &str = "40 56 48 83 EC 30 48 89 5C 24 40 48 8B F1 48 8B 59 50 48 89 59 58 80 B9 8B 08 00 00 00 48 8B 5C 24 40 75 21 48 8B 49 40 4C 8D 05";
/// In there: the address of the function that takes over one device.
const TAKE: usize = 43;

/// In the manager: the list of controllers, its end, and the end of its room; the window that hears of devices; and all of it.
const LIST: usize = 0x50;
const END: usize = 0x58;
const ROOM: usize = 0x60;
const WINDOW: usize = 0xA8;
const SIZE: usize = 0x908;

const CONTROLLERS: u32 = 4;
const ATTACHED: u32 = 1;
const MOST: usize = 60;

/// `DIDEVICEINSTANCEW`.
type Device = [u8; 1100];
type Take = unsafe extern "system" fn(*const Device, *mut c_void) -> i32;

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static TAKE_OVER: AtomicUsize = AtomicUsize::new(0);
static SEARCHING: AtomicBool = AtomicBool::new(false);
/// Another report came while the search was under way.
static AGAIN: AtomicBool = AtomicBool::new(false);
static KNOWN: Mutex<Known> = Mutex::new(Known { now: None, news: None });

struct Known {
    /// What the game goes by.
    now: Option<Found>,
    /// What a search has found since.
    news: Option<Found>,
}

#[derive(Clone)]
struct Found {
    devices: Vec<Device>,
    /// Those of them that the game wants: no mouse, no keyboard, none for Xbox.
    wanted: Vec<GUID>,
}

pub fn start() {
    let Some(target) = find_function("the search for controllers", CODE) else { return };
    TAKE_OVER.store(relative(target + TAKE, 4), Relaxed);
    // SAFETY: the function with that code, and one that takes the same.
    match unsafe { hook::function_into(target, search as *const () as usize, &ORIGINAL) } {
        Ok(()) => log!("the search for controllers runs beside the game"),
        Err(e) => log!("the search for controllers stays as it is: {e}"),
    }
}

fn known() -> MutexGuard<'static, Known> {
    KNOWN.lock().unwrap_or_else(|e| e.into_inner())
}

unsafe extern "system" fn search(manager: *mut u8) {
    // SAFETY: the game's own functions with the living manager, whose lock the caller holds.
    unsafe {
        let original = transmute::<usize, unsafe extern "system" fn(*mut u8)>(ORIGINAL.load(Relaxed));
        if !DEVICES.on() {
            known().now = None;
            return original(manager);
        }
        let mut known = known();
        if known.now.is_none() {
            // The first time, at the start of the game.
            known.now = ask(&mut Manager::of(manager));
        } else if let Some(news) = known.news.take() {
            known.now = Some(news);
        } else {
            // Until it is known better, the controllers are the ones from before.
            AGAIN.store(true, Release);
            if !SEARCHING.swap(true, AcqRel) {
                let copy = Manager::of(manager);
                std::thread::spawn(move || follow(copy));
            }
        }
        let Some(found) = &known.now else { return original(manager) };
        // The same list serves the controllers for Xbox and PlayStation, so it has to be filled anew each time.
        manager.add(END).cast::<usize>().write(manager.add(LIST).cast::<usize>().read());
        let take = transmute::<usize, Take>(TAKE_OVER.load(Relaxed));
        found.devices.iter().for_each(|device| _ = take(device, manager.cast()));
    }
}

/// A copy of the manager with a list of its own, for the game's function that takes devices over.
struct Manager {
    all: Box<[u64; SIZE / 8]>,
    list: Box<[GUID; MOST + 4]>,
}

impl Manager {
    /// # Safety
    /// The living manager.
    unsafe fn of(manager: *const u8) -> Self {
        // SAFETY: as promised.
        Self { all: Box::new(unsafe { manager.cast::<[u64; SIZE / 8]>().read() }), list: Box::new([GUID::zeroed(); MOST + 4]) }
    }

    fn found(&self) -> &[GUID] {
        let count = (self.all[END / 8] as usize - self.list.as_ptr() as usize) / size_of::<GUID>();
        &self.list[..count.min(self.list.len())]
    }
}

struct Search<'a> {
    manager: &'a mut Manager,
    devices: Vec<Device>,
}

unsafe extern "system" fn collect(device: *const Device, search: *mut c_void) -> i32 {
    // SAFETY: what `ask` handed over, and a device from DirectInput.
    unsafe {
        let search = &mut *search.cast::<Search>();
        search.devices.push(device.read());
        // It also remembers which kinds of devices are for Xbox. That is the slow part.
        transmute::<usize, Take>(TAKE_OVER.load(Relaxed))(device, search.manager.all.as_mut_ptr().cast());
        i32::from(search.devices.len() < MOST)
    }
}

/// Asks DirectInput which controllers there are.
fn ask(manager: &mut Manager) -> Option<Found> {
    type Create = unsafe extern "system" fn(*mut c_void, u32, *const GUID, *mut *mut c_void, *mut c_void) -> i32;
    type Enumerate = unsafe extern "system" fn(*mut c_void, u32, unsafe extern "system" fn(*const Device, *mut c_void) -> i32, *mut c_void, u32) -> i32;
    const DIRECT_INPUT: GUID = GUID::from_u128(0xBF798031_483A_4DA2_AA99_5D64ED369700);
    let list = manager.list.as_ptr();
    manager.all[LIST / 8] = list as u64;
    manager.all[END / 8] = list as u64;
    manager.all[ROOM / 8] = list.wrapping_add(manager.list.len()) as u64;
    // SAFETY: an object of our own, called as its interface says, and let go at the end.
    unsafe {
        let create = transmute::<unsafe extern "system" fn() -> isize, Create>(GetProcAddress(GetModuleHandleW(w!("dinput8.dll")).ok()?, s!("DirectInput8Create"))?);
        let mut input = null_mut();
        if create(GetModuleHandleW(None).ok()?.0, 0x800, &DIRECT_INPUT, &mut input, null_mut()) < 0 || input.is_null() {
            return None;
        }
        let table = input.cast::<*const usize>().read();
        let mut search = Search { manager: &mut *manager, devices: Vec::new() };
        let done = transmute::<usize, Enumerate>(table.add(4).read())(input, CONTROLLERS, collect, (&raw mut search).cast(), ATTACHED);
        let devices = std::mem::take(&mut search.devices);
        transmute::<usize, unsafe extern "system" fn(*mut c_void) -> u32>(table.add(2).read())(input);
        (done >= 0).then(|| Found { devices, wanted: manager.found().to_vec() })
    }
}

fn follow(mut manager: Manager) {
    // SAFETY: plain call, for the list of all devices that the game's function asks for.
    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    loop {
        if !AGAIN.swap(false, AcqRel) {
            SEARCHING.store(false, Release);
            // One more report may have come right before that, and left it to this thread.
            if AGAIN.load(Acquire) && !SEARCHING.swap(true, AcqRel) {
                continue;
            }
            break;
        }
        let begin = Instant::now();
        let found = ask(&mut manager);
        let time = begin.elapsed().as_millis();
        #[cfg(feature = "rig")]
        crate::stats::SEARCHES.add(1);
        let Some(found) = found else { continue };
        let mut known = known();
        let others = known.news.as_ref().or(known.now.as_ref()).is_none_or(|k| k.wanted != found.wanted);
        if others || time >= 20 {
            log!("searched for controllers beside the game, {time} ms: {}", if others { "others than before" } else { "the same" });
        }
        if others {
            known.news = Some(found);
            drop(known);
            tell(HWND(manager.all[WINDOW / 8] as *mut c_void));
        }
    }
    if com {
        // SAFETY: the counterpart of the call above.
        unsafe { CoUninitialize() };
    }
}

/// The game looks for its controllers again when a device is reported.
fn tell(window: HWND) {
    #[repr(C)]
    struct Report {
        size: u32,
        kind: u32,
        reserved: u32,
        class: GUID,
        name: [u16; 2],
    }
    const INTERFACE: u32 = 5;
    const CAME: usize = 0x8000;
    const HID: GUID = GUID::from_u128(0x4D1E55B2_F16F_11CF_88CB_001111000030);
    let report = Report { size: size_of::<Report>() as u32, kind: INTERFACE, reserved: 0, class: HID, name: [0; 2] };
    // SAFETY: the window's thread reads the report before the call returns.
    unsafe { SendMessageTimeoutW(window, WM_DEVICECHANGE, WPARAM(CAME), LPARAM(&raw const report as isize), SMTO_NORMAL, 5000, None) };
}
