//! Follows the game's use of Direct3D 12 from the start: whoever listens hears about the device, the queues, the swap
//! chain and every presented frame. Has to be set up before the game creates its device, so in DllMain.
use std::{
    cell::Cell,
    ffi::c_void,
    mem::transmute,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
    },
};

use windows::{
    Win32::Graphics::{
        Direct3D12::*,
        Dxgi::{IDXGIFactory2, IDXGISwapChain3, IDXGISwapChain4},
    },
    core::Interface,
};

use crate::{
    hook,
    iat::{self, Import},
    log,
};

/// Everything has a default that does nothing.
pub trait Listener: Send + Sync {
    fn device(&self, _device: &ID3D12Device) {}
    fn queue(&self, _queue: &ID3D12CommandQueue, _kind: D3D12_COMMAND_LIST_TYPE) {}
    fn swap_chain(&self, _swap_chain: &IDXGISwapChain3, _queue: &ID3D12CommandQueue) {}
    /// What to do with a swap chain that was just made.
    fn choose(&self, _factory: &IDXGIFactory2, _swap_chain: &IDXGISwapChain3, _queue: &ID3D12CommandQueue) -> Choice {
        Choice::Follow
    }
    /// Before the game's back buffers are given up because the size changes.
    fn before_resize(&self, _swap_chain: &IDXGISwapChain3) {}
    fn before_present(&self, _swap_chain: &IDXGISwapChain3) {}
    fn after_present(&self, _swap_chain: &IDXGISwapChain3) {}
    fn before_execute(&self, _queue: &ID3D12CommandQueue, _lists: &[Option<ID3D12CommandList>]) {}
}

pub enum Choice {
    /// Hear about its pictures.
    Follow,
    /// It is none of the game's.
    Ignore,
    /// The game gets this one instead. The listener then hears nothing about sizes and presents from here anymore.
    Replace(IDXGISwapChain4),
}

/// Mods make little swap chains of their own, to look at how one is built.
pub fn is_helper(chain: &IDXGISwapChain3) -> bool {
    // SAFETY: a live swap chain.
    unsafe { chain.GetDesc1() }.is_ok_and(|d| d.Width < 640 || d.Height < 360)
}

static LISTENER: OnceLock<&'static dyn Listener> = OnceLock::new();
static ALOOF: AtomicBool = AtomicBool::new(false);

/// Swap chains made meanwhile are none of the game's, so nobody hears about them.
pub fn aloof<R>(work: impl FnOnce() -> R) -> R {
    ALOOF.store(true, Relaxed);
    let result = work();
    ALOOF.store(false, Relaxed);
    result
}

macro_rules! originals {
    ($($name:ident),*) => { $(static $name: AtomicUsize = AtomicUsize::new(0);)* };
}
originals!(
    CREATE_DEVICE, CREATE_FACTORY, CREATE_FACTORY1, CREATE_QUEUE, SWAP_CHAIN, SWAP_CHAIN_HWND, PRESENT,
    PRESENT1, RESIZE, RESIZE1
);

static EXECUTE: [AtomicUsize; 3] = [const { AtomicUsize::new(0) }; 3];

/// Calls the original function that was stored for a hook.
macro_rules! real {
    ($slot:ident, ($($type:ty),*) -> $result:ty, ($($arg:expr),*)) => {{
        // SAFETY: filled with the real function, of this signature, before the hook went in.
        let f: unsafe extern "system" fn($($type),*) -> $result = unsafe { transmute($slot.load(Relaxed)) };
        unsafe { f($($arg),*) }
    }};
}

/// Starts to listen. Returns false if the game's imports aren't there.
pub fn listen(listener: &'static dyn Listener) -> bool {
    follow(listener, 3)
}

/// The same without the swap chain: only the device, the queues and their work.
pub fn listen_to_queues(listener: &'static dyn Listener) -> bool {
    follow(listener, 1)
}

fn follow(listener: &'static dyn Listener, how_many: usize) -> bool {
    if LISTENER.set(listener).is_err() {
        return false;
    }
    let hooks: [(Import, &AtomicUsize, usize); 3] = [
        (Import::Ordinal("d3d12.dll", 101), &CREATE_DEVICE, create_device as *const () as usize),
        (Import::Name("CreateDXGIFactory"), &CREATE_FACTORY, create_factory as *const () as usize),
        (Import::Name("CreateDXGIFactory1"), &CREATE_FACTORY1, create_factory1 as *const () as usize),
    ];
    hooks.into_iter().take(how_many).all(|(import, original, hook)| {
        // The original first: another thread may call as soon as the import is changed.
        iat::read(import).is_some_and(|real| {
            original.store(real, Relaxed);
            iat::hook(import, hook).is_some()
        })
    })
}

fn patch(object: *const c_void, done: &AtomicBool, methods: &[(usize, &AtomicUsize, usize)]) {
    if object.is_null() || done.swap(true, Relaxed) {
        return;
    }
    for (index, original, detour) in methods {
        // SAFETY: a COM object the game just got, and indices from the interface's definition.
        unsafe {
            let real = object.cast::<*const usize>().read().add(*index).read();
            original.store(real, Relaxed);
            hook::method(object, *index, *detour);
        }
    }
}

unsafe extern "system" fn create_device(adapter: usize, level: i32, riid: usize, out: *mut *mut c_void) -> i32 {
    let result = real!(CREATE_DEVICE, (usize, i32, usize, *mut *mut c_void) -> i32, (adapter, level, riid, out));
    if result >= 0 && !out.is_null() {
        // SAFETY: the call succeeded, so there is a device.
        unsafe {
            let raw = *out;
            static DONE: AtomicBool = AtomicBool::new(false);
            patch(raw, &DONE, &[(8, &CREATE_QUEUE, create_queue as *const () as usize)]);
            if let (Some(device), Some(l)) = (ID3D12Device::from_raw_borrowed(&raw), LISTENER.get()) {
                l.device(device);
            }
        }
    }
    result
}

unsafe extern "system" fn create_queue(
    this: usize,
    desc: *const D3D12_COMMAND_QUEUE_DESC,
    riid: usize,
    out: *mut *mut c_void,
) -> i32 {
    let result = real!(CREATE_QUEUE, (usize, *const D3D12_COMMAND_QUEUE_DESC, usize, *mut *mut c_void) -> i32, (this, desc, riid, out));
    if result >= 0 && !out.is_null() {
        // SAFETY: as above.
        unsafe {
            let raw = *out;
            follow_queue(raw);
            if let (Some(queue), Some(l)) = (ID3D12CommandQueue::from_raw_borrowed(&raw), LISTENER.get()) {
                l.queue(queue, (*desc).Type);
            }
        }
    }
    result
}

/// The method tables of the queues, in the order of `EXECUTE`.
static TABLES: Mutex<Vec<usize>> = Mutex::new(Vec::new());

/// Queues of different kinds may have different methods. Nothing says that they are the same everywhere.
unsafe fn follow_queue(queue: *const c_void) {
    let detours = [execute::<0> as *const () as usize, execute::<1> as *const () as usize, execute::<2> as *const () as usize];
    // SAFETY: a COM object the game just got; ExecuteCommandLists is the 10th method.
    unsafe {
        let table = queue.cast::<usize>().read();
        let mut tables = TABLES.lock().unwrap_or_else(|e| e.into_inner());
        if tables.contains(&table) || tables.len() == detours.len() {
            return;
        }
        EXECUTE[tables.len()].store((table as *const usize).add(10).read(), Relaxed);
        hook::method(queue, 10, detours[tables.len()]);
        tables.push(table);
    }
}

unsafe extern "system" fn execute<const TABLE: usize>(this: *mut c_void, count: u32, lists: *const Option<ID3D12CommandList>) {
    if count > 0 && !lists.is_null() && !QUIET.get() {
        // SAFETY: the game's own arguments; the object is only borrowed.
        unsafe {
            if let (Some(queue), Some(l)) = (ID3D12CommandQueue::from_raw_borrowed(&this), LISTENER.get()) {
                l.before_execute(queue, std::slice::from_raw_parts(lists, count as usize));
            }
        }
    }
    // SAFETY: filled with the real method before the hook went in.
    let real: unsafe extern "system" fn(*mut c_void, u32, *const Option<ID3D12CommandList>) = unsafe { transmute(EXECUTE[TABLE].load(Relaxed)) };
    unsafe { real(this, count, lists) }
}

/// Where the calls go that hand lists to the card, once there is a queue.
pub fn real_execute() -> Option<usize> {
    Some(EXECUTE[0].load(Relaxed)).filter(|at| *at != 0)
}

/// Submits without anyone hearing of it who follows the queue as well and was there later, such as another of our mods. For
/// callers that hold a lock which those could be waiting for.
pub fn execute_beneath(queue: &ID3D12CommandQueue, lists: &[Option<ID3D12CommandList>]) {
    // SAFETY: a live object, and the real method of its kind.
    unsafe {
        let table = queue.as_raw().cast::<usize>().read();
        let known = TABLES.lock().unwrap_or_else(|e| e.into_inner()).iter().position(|t| *t == table);
        match known {
            Some(i) => {
                let real: unsafe extern "system" fn(*mut c_void, u32, *const Option<ID3D12CommandList>) = transmute(EXECUTE[i].load(Relaxed));
                real(queue.as_raw(), lists.len() as u32, lists.as_ptr());
            }
            None => execute_quietly(queue, lists),
        }
    }
}

thread_local! {
    static QUIET: Cell<bool> = const { Cell::new(false) };
}

/// Submits without telling the listener.
pub fn execute_quietly(queue: &ID3D12CommandQueue, lists: &[Option<ID3D12CommandList>]) {
    QUIET.set(true);
    // SAFETY: valid arguments.
    unsafe { queue.ExecuteCommandLists(lists) };
    QUIET.set(false);
}

unsafe extern "system" fn create_factory(riid: usize, out: *mut *mut c_void) -> i32 {
    let result = real!(CREATE_FACTORY, (usize, *mut *mut c_void) -> i32, (riid, out));
    patch_factory(result, out);
    result
}

unsafe extern "system" fn create_factory1(riid: usize, out: *mut *mut c_void) -> i32 {
    let result = real!(CREATE_FACTORY1, (usize, *mut *mut c_void) -> i32, (riid, out));
    patch_factory(result, out);
    result
}

fn patch_factory(result: i32, out: *mut *mut c_void) {
    if result >= 0 && !out.is_null() {
        static DONE: AtomicBool = AtomicBool::new(false);
        // SAFETY: the call succeeded, so there is a factory.
        patch(unsafe { *out }, &DONE, &[
            (10, &SWAP_CHAIN, create_swap_chain as *const () as usize),
            (15, &SWAP_CHAIN_HWND, create_swap_chain_hwnd as *const () as usize),
        ]);
    }
}

unsafe extern "system" fn create_swap_chain(this: usize, queue: *mut c_void, desc: usize, out: *mut *mut c_void) -> i32 {
    let result = real!(SWAP_CHAIN, (usize, *mut c_void, usize, *mut *mut c_void) -> i32, (this, queue, desc, out));
    new_swap_chain(result, this, queue, out);
    result
}

unsafe extern "system" fn create_swap_chain_hwnd(
    this: usize,
    queue: *mut c_void,
    window: usize,
    desc: usize,
    fullscreen: usize,
    output: usize,
    out: *mut *mut c_void,
) -> i32 {
    let result = real!(
        SWAP_CHAIN_HWND,
        (usize, *mut c_void, usize, usize, usize, usize, *mut *mut c_void) -> i32,
        (this, queue, window, desc, fullscreen, output, out)
    );
    new_swap_chain(result, this, queue, out);
    result
}

fn new_swap_chain(result: i32, factory: usize, queue: *mut c_void, out: *mut *mut c_void) {
    if result < 0 || out.is_null() || ALOOF.load(Relaxed) {
        return;
    }
    // SAFETY: the call succeeded, so there is a swap chain; the factory and the queue are the game's.
    unsafe {
        let raw = *out;
        let unknown = windows::core::IUnknown::from_raw_borrowed(&raw);
        let queue = windows::core::IUnknown::from_raw_borrowed(&queue);
        let (Some(chain), Some(queue), Some(l)) = (unknown, queue, LISTENER.get()) else { return };
        let (Ok(chain), Ok(queue)) = (chain.cast::<IDXGISwapChain3>(), queue.cast::<ID3D12CommandQueue>()) else {
            return log!("the swap chain isn't a Direct3D 12 one");
        };
        let factory = factory as *mut c_void;
        let factory = windows::core::IUnknown::from_raw_borrowed(&factory).and_then(|f| f.cast::<IDXGIFactory2>().ok());
        match factory.map_or(Choice::Follow, |f| l.choose(&f, &chain, &queue)) {
            Choice::Follow => {}
            Choice::Ignore => return,
            Choice::Replace(other) => {
                // The game's reference to the first one goes.
                drop(windows::core::IUnknown::from_raw(raw));
                *out = other.into_raw();
                return;
            }
        }
        static DONE: AtomicBool = AtomicBool::new(false);
        patch(raw, &DONE, &[
            (8, &PRESENT, present as *const () as usize),
            (13, &RESIZE, resize as *const () as usize),
            (22, &PRESENT1, present1 as *const () as usize),
            (39, &RESIZE1, resize1 as *const () as usize),
        ]);
        l.swap_chain(&chain, &queue);
    }
}

fn with_chain(this: *mut c_void, tell: impl Fn(&dyn Listener, &IDXGISwapChain3)) {
    // SAFETY: the game's swap chain, only borrowed. Every one of DXGI 1.4 and newer is an IDXGISwapChain3.
    if let (Some(chain), Some(l)) = (unsafe { IDXGISwapChain3::from_raw_borrowed(&this) }, LISTENER.get()) {
        tell(*l, chain);
    }
}

unsafe extern "system" fn present(this: *mut c_void, interval: u32, flags: u32) -> i32 {
    with_chain(this, |l, c| l.before_present(c));
    let result = real!(PRESENT, (*mut c_void, u32, u32) -> i32, (this, interval, flags));
    with_chain(this, |l, c| l.after_present(c));
    result
}

unsafe extern "system" fn present1(this: *mut c_void, interval: u32, flags: u32, parameters: usize) -> i32 {
    with_chain(this, |l, c| l.before_present(c));
    let result = real!(PRESENT1, (*mut c_void, u32, u32, usize) -> i32, (this, interval, flags, parameters));
    with_chain(this, |l, c| l.after_present(c));
    result
}

unsafe extern "system" fn resize(this: *mut c_void, count: u32, width: u32, height: u32, format: u32, flags: u32) -> i32 {
    with_chain(this, |l, c| l.before_resize(c));
    real!(RESIZE, (*mut c_void, u32, u32, u32, u32, u32) -> i32, (this, count, width, height, format, flags))
}

unsafe extern "system" fn resize1(
    this: *mut c_void,
    count: u32,
    width: u32,
    height: u32,
    format: u32,
    flags: u32,
    nodes: usize,
    queues: usize,
) -> i32 {
    with_chain(this, |l, c| l.before_resize(c));
    real!(
        RESIZE1,
        (*mut c_void, u32, u32, u32, u32, u32, usize, usize) -> i32,
        (this, count, width, height, format, flags, nodes, queues)
    )
}
