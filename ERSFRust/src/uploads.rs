//! Textures and buffers that are made with content: some 8,000 per fast travel. For each of them the engine makes a buffer that
//! the graphics card can read, a command list, memory for that, a fence and an event, hands over the one copy, and sleeps until the
//! card has done it. Here all of them share one buffer and few lists, and nobody waits: the card's other queues do, before they
//! get work that could need the new things.
use std::{
    cell::Cell,
    collections::VecDeque,
    ffi::c_void,
    mem::{ManuallyDrop, transmute},
    ptr::{copy_nonoverlapping, null_mut, write_bytes},
    sync::{
        Mutex, MutexGuard, OnceLock, PoisonError,
        atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::*},
    },
};

use elden_common::{
    d3d12::{self, Listener},
    hook::{self, Registers},
    log, module,
    pattern::Pattern,
};
use ersf_core::ring::{Ring, Taken};
use windows::{
    Win32::{
        Foundation::HANDLE,
        Graphics::{Direct3D12::*, Dxgi::Common::*},
        System::Threading::*,
    },
    core::{GUID, HRESULT, Interface},
};

use crate::{files, settings::UPLOADS};

/// Makes a thing, and fills it if there is content.
const MAKE: &str = "40 55 53 56 57 41 54 41 55 41 56 41 57 48 8D AC 24 D8 FE FF FF 48 81 EC 28 02 00 00 48 C7 45 50 FE FF FF FF";
/// In it, once the thing is there: `if (!content) return 0;`, and where the filling begins.
const FILL: &str = "4D 85 E4 75 07 32 C0 E9 ?? ?? ?? ?? BE 01 00 00 00";
const RETURN: usize = 5;
const BEGIN: usize = 12;

/// In what the function gets to know about the memory: the heap to put the thing into.
const HEAP: usize = 0x48;

const ROOM: u64 = 64 << 20;
/// Larger ones are left to the engine.
const LARGE: u64 = ROOM / 4;
/// With this much in it a list goes to the card at once.
const ENOUGH: u64 = 2 << 20;

/// Content of one part of a texture. A buffer has one of them, and only the place counts.
#[repr(C)]
struct Content {
    at: *const u8,
    row: u32,
    slice: u32,
}

/// What the function was called with.
#[derive(Clone, Copy)]
struct Call {
    out: *const *mut c_void,
    desc: *const D3D12_RESOURCE_DESC,
    content: *const Content,
    size: *const u64,
    device: *mut c_void,
    /// It lies in memory that the engine shares out by itself.
    placed: bool,
}

thread_local! {
    static CALL: Cell<Option<Call>> = const { Cell::new(None) };
    static EVENT: Cell<HANDLE> = const { Cell::new(HANDLE(null_mut())) };
}

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static DONE: AtomicUsize = AtomicUsize::new(0);
/// The thread that nobody should keep waiting.
static MAIN: AtomicU32 = AtomicU32::new(0);
/// The card's other queues have to wait for this number.
static WANTED: AtomicU64 = AtomicU64::new(0);
/// There is something in the open list.
static OPEN: AtomicBool = AtomicBool::new(false);

struct List {
    list: ID3D12GraphicsCommandList,
    memory: ID3D12CommandAllocator,
}

/// The methods of a list as Direct3D has them, read before anyone could put something in front of them. They are called while
/// the lock is held, and what another mod does in front of them might be waiting for that lock.
struct Methods {
    close: unsafe extern "system" fn(*mut c_void) -> HRESULT,
    reset: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void) -> HRESULT,
    reset_memory: unsafe extern "system" fn(*mut c_void) -> HRESULT,
    copy_buffer: unsafe extern "system" fn(*mut c_void, *mut c_void, u64, *mut c_void, u64, u64),
    copy_texture: unsafe extern "system" fn(
        *mut c_void,
        *const D3D12_TEXTURE_COPY_LOCATION,
        u32,
        u32,
        u32,
        *const D3D12_TEXTURE_COPY_LOCATION,
        *const D3D12_BOX,
    ),
    create_memory: unsafe extern "system" fn(*mut c_void, i32, *const GUID, *mut *mut c_void) -> HRESULT,
    create_list: unsafe extern "system" fn(*mut c_void, u32, i32, *mut c_void, *mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
}
static METHODS: OnceLock<Methods> = OnceLock::new();

impl List {
    fn new(device: &ID3D12Device, methods: &Methods) -> windows::core::Result<Self> {
        // SAFETY: the interfaces that the two calls are asked for.
        unsafe {
            let (mut memory, mut list) = (null_mut(), null_mut());
            let kind = D3D12_COMMAND_LIST_TYPE_COPY.0;
            (methods.create_memory)(device.as_raw(), kind, &ID3D12CommandAllocator::IID, &mut memory).ok()?;
            let memory = ID3D12CommandAllocator::from_raw(memory);
            (methods.create_list)(device.as_raw(), 0, kind, memory.as_raw(), null_mut(), &ID3D12GraphicsCommandList::IID, &mut list).ok()?;
            Ok(Self { list: ID3D12GraphicsCommandList::from_raw(list), memory })
        }
    }
}

/// Reads the methods of the device and of a list for copies.
fn learn(device: &ID3D12Device) -> windows::core::Result<Methods> {
    // SAFETY: the methods at their places in the tables, with the arguments that they have.
    unsafe {
        let of_device = |index: usize| device.as_raw().cast::<*const usize>().read().add(index).read();
        let (create_memory, create_list) = (of_device(9), of_device(12));
        let memory: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COPY)?;
        let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COPY, &memory, None)?;
        // While it is open, except for the one that a closed list gets: nothing says that both have the same.
        let open = list.as_raw().cast::<*const usize>().read();
        list.Close()?;
        let closed = list.as_raw().cast::<*const usize>().read();
        let of_list = |index: usize| if index == 10 { closed.add(index).read() } else { open.add(index).read() };
        let reset_memory = memory.as_raw().cast::<*const usize>().read().add(8).read();
        Ok(Methods {
            close: transmute::<usize, unsafe extern "system" fn(*mut c_void) -> HRESULT>(of_list(9)),
            reset: transmute::<usize, unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void) -> HRESULT>(of_list(10)),
            copy_buffer: transmute::<usize, unsafe extern "system" fn(*mut c_void, *mut c_void, u64, *mut c_void, u64, u64)>(of_list(15)),
            copy_texture: transmute::<
                usize,
                unsafe extern "system" fn(
                    *mut c_void,
                    *const D3D12_TEXTURE_COPY_LOCATION,
                    u32,
                    u32,
                    u32,
                    *const D3D12_TEXTURE_COPY_LOCATION,
                    *const D3D12_BOX,
                ),
            >(of_list(16)),
            reset_memory: transmute::<usize, unsafe extern "system" fn(*mut c_void) -> HRESULT>(reset_memory),
            create_memory: transmute::<usize, unsafe extern "system" fn(*mut c_void, i32, *const GUID, *mut *mut c_void) -> HRESULT>(create_memory),
            create_list: transmute::<
                usize,
                unsafe extern "system" fn(*mut c_void, u32, i32, *mut c_void, *mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
            >(create_list),
        })
    }
}

struct Uploads {
    methods: &'static Methods,
    device: ID3D12Device,
    /// An own one, which never waits for another. The engine's might wait for the very queue that waits for these copies.
    queue: ID3D12CommandQueue,
    fence: ID3D12Fence,
    buffer: ID3D12Resource,
    at: *mut u8,
    ring: Ring,
    open: Option<List>,
    /// What the card reaches when it is through with the open list.
    number: u64,
    bytes: u64,
    /// Lists that were handed over, with their numbers.
    given: VecDeque<(u64, List)>,
    /// Things stay until their copy is done, whatever the engine does with them.
    held: VecDeque<(u64, ID3D12Resource)>,
}
// SAFETY: Direct3D 12 objects can be used from any thread, and the memory behind `at` belongs to whoever took it from the ring.
unsafe impl Send for Uploads {}

static UPLOADS_: Mutex<Option<Uploads>> = Mutex::new(None);

fn lock() -> MutexGuard<'static, Option<Uploads>> {
    UPLOADS_.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Uploads {
    fn new(device: &ID3D12Device) -> windows::core::Result<Self> {
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: ROOM,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() };
        let (mut buffer, mut at) = (None::<ID3D12Resource>, null_mut());
        // SAFETY: complete descriptions. The buffer stays mapped for as long as it lives, which is allowed for this kind.
        unsafe {
            device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_GENERIC_READ, None, &mut buffer)?;
            let buffer = buffer.ok_or_else(windows::core::Error::empty)?;
            buffer.Map(0, Some(&D3D12_RANGE::default()), Some(&mut at))?;
            Ok(Self {
                methods: METHODS.get().ok_or_else(windows::core::Error::empty)?,
                device: device.clone(),
                queue: device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_COPY, ..Default::default() })?,
                fence: device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?,
                buffer,
                at: at.cast(),
                ring: Ring::new(ROOM),
                open: None,
                number: 1,
                bytes: 0,
                given: VecDeque::new(),
                held: VecDeque::new(),
            })
        }
    }

    fn tidy(&mut self) -> Vec<ID3D12Resource> {
        // SAFETY: a plain call.
        let reached = unsafe { self.fence.GetCompletedValue() };
        self.ring.reached(reached);
        let n = self.held.iter().take_while(|(number, _)| *number <= reached).count();
        self.held.drain(..n).map(|(_, thing)| thing).collect()
    }

    fn list(&mut self) -> windows::core::Result<&ID3D12GraphicsCommandList> {
        if self.open.is_none() {
            // SAFETY: the card is through with a list whose number it has reached.
            let made = unsafe {
                let free = self.given.front().is_some_and(|(number, _)| *number <= self.fence.GetCompletedValue());
                match if free { self.given.pop_front() } else { None } {
                    Some((_, l)) => {
                        (self.methods.reset_memory)(l.memory.as_raw()).ok()?;
                        (self.methods.reset)(l.list.as_raw(), l.memory.as_raw(), null_mut()).ok()?;
                        l
                    }
                    None => List::new(&self.device, self.methods)?,
                }
            };
            self.open = Some(made);
        }
        Ok(&self.open.as_ref().expect("just made").list)
    }

    /// Gives the open list to the card. Returns the number of the last one that has it.
    fn hand_over(&mut self) -> u64 {
        if let Some(open) = self.open.take() {
            OPEN.store(false, Relaxed);
            // SAFETY: the list is complete, and everything in it is held until the card has reached the number.
            unsafe {
                match (self.methods.close)(open.list.as_raw()).ok() {
                    Ok(()) => d3d12::execute_beneath(&self.queue, &[open.list.cast().ok()]),
                    // The card must not get a broken one. Its things stay empty.
                    Err(e) => log!("uploads: a list is broken: {e}"),
                }
                let _ = self.queue.Signal(&self.fence, self.number);
            }
            self.given.push_back((self.number, open));
            self.number += 1;
            self.bytes = 0;
        }
        self.number - 1
    }
}

/// Sleeps until the card has reached the number.
fn wait(fence: &ID3D12Fence, number: u64) {
    // SAFETY: an event of this thread, which stays for the next time.
    unsafe {
        if fence.GetCompletedValue() >= number {
            return;
        }
        if EVENT.get().is_invalid() {
            EVENT.set(CreateEventW(None, false, false, None).unwrap_or_default());
        }
        if fence.SetEventOnCompletion(number, EVENT.get()).is_ok() {
            WaitForSingleObject(EVENT.get(), INFINITE);
        }
    }
}

/// How the parts of a thing lie in a buffer.
struct Layout {
    parts: Vec<D3D12_PLACED_SUBRESOURCE_FOOTPRINT>,
    rows: Vec<u32>,
    bytes_of_row: Vec<u64>,
    total: u64,
}

fn layout(device: &ID3D12Device, desc: &D3D12_RESOURCE_DESC) -> Layout {
    let array = matches!(desc.Dimension, D3D12_RESOURCE_DIMENSION_TEXTURE1D | D3D12_RESOURCE_DIMENSION_TEXTURE2D);
    let count = usize::from(desc.MipLevels.max(1)) * if array { usize::from(desc.DepthOrArraySize.max(1)) } else { 1 };
    let mut l = Layout { parts: vec![Default::default(); count], rows: vec![0; count], bytes_of_row: vec![0; count], total: 0 };
    // SAFETY: room for that many parts.
    unsafe {
        device.GetCopyableFootprints(
            desc,
            0,
            count as u32,
            0,
            Some(l.parts.as_mut_ptr()),
            Some(l.rows.as_mut_ptr()),
            Some(l.bytes_of_row.as_mut_ptr()),
            Some(&mut l.total),
        );
    }
    l
}

/// Copies the content to where the card can read it.
unsafe fn write(call: &Call, desc: &D3D12_RESOURCE_DESC, l: &Layout, to: *mut u8) {
    // SAFETY: the engine's description of its content, and as much room as the layout says.
    unsafe {
        if desc.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER {
            let size = (*call.size).min(l.total) as usize;
            copy_nonoverlapping((*call.content).at, to, size);
            write_bytes(to.add(size), 0, l.total as usize - size);
            return;
        }
        for (i, part) in l.parts.iter().enumerate() {
            let content = &*call.content.add(i);
            let row_to = part.Footprint.RowPitch as usize;
            for slice in 0..part.Footprint.Depth as usize {
                let from = content.at.add(slice * content.slice as usize);
                let to = to.add(part.Offset as usize + slice * row_to * l.rows[i] as usize);
                let bytes = l.bytes_of_row[i] as usize;
                if content.row as usize == row_to {
                    copy_nonoverlapping(from, to, row_to * (l.rows[i] as usize - 1) + bytes);
                } else {
                    for row in 0..l.rows[i] as usize {
                        copy_nonoverlapping(from.add(row * content.row as usize), to.add(row * row_to), bytes);
                    }
                }
            }
        }
    }
}

/// Without counting. The thing is held for as long as the list needs it.
fn place(thing: &ID3D12Resource, kind: D3D12_TEXTURE_COPY_TYPE, what: D3D12_TEXTURE_COPY_LOCATION_0) -> D3D12_TEXTURE_COPY_LOCATION {
    // SAFETY: the same pointer, never released through this copy.
    D3D12_TEXTURE_COPY_LOCATION { pResource: unsafe { std::mem::transmute_copy::<_, ManuallyDrop<Option<ID3D12Resource>>>(thing) }, Type: kind, Anonymous: what }
}

fn upload(call: &Call) -> windows::core::Result<bool> {
    // SAFETY: the engine's own arguments, all of them alive during its call.
    let (desc, device, thing) = unsafe {
        let Some(device) = ID3D12Device::from_raw_borrowed(&call.device) else { return Ok(false) };
        let raw = call.out.read();
        let Some(thing) = ID3D12Resource::from_raw_borrowed(&raw) else { return Ok(false) };
        (&*call.desc, device, thing.clone())
    };
    let l = layout(device, desc);
    if l.total == 0 || l.total > LARGE {
        return Ok(false);
    }
    let (taken, at) = loop {
        if lock().is_none() {
            // Made, and let go if another thread was faster, without the lock: others may follow what happens to such things.
            let mut new = Some(Uploads::new(device)?);
            let mut all = lock();
            if all.is_none() {
                *all = new.take();
            }
            drop(all);
            drop(new);
        }
        let mut all = lock();
        let Some(u) = all.as_mut().filter(|u| u.device == *device) else { return Ok(false) };
        let gone = u.tidy();
        // The start of a texture's part has to be a multiple of 512.
        if let Some(taken) = u.ring.take(l.total, 512) {
            let at = u.at;
            drop(all);
            drop(gone);
            break (taken, at);
        }
        u.hand_over();
        let (fence, next) = (u.fence.clone(), u.ring.next());
        drop(all);
        drop(gone);
        match next {
            Some(number) => wait(&fence, number),
            // Another thread is still writing its content.
            None => std::thread::yield_now(),
        }
    };
    // SAFETY: this part of the buffer belongs to this call until it is given back.
    unsafe { write(call, desc, &l, at.add(taken.at as usize)) };
    // The engine gives shared memory to the next thing as soon as this one is gone and doesn't know about the copy, so that has to be
    // over first.
    let patient = call.placed || !files::loading() && unsafe { GetCurrentThreadId() } != MAIN.load(Relaxed);
    let mut all = lock();
    let Some(u) = all.as_mut() else { return Ok(false) };
    if let Err(e) = record(u, &thing, desc, &l, taken) {
        u.ring.free_after(taken, 0);
        return Err(e);
    }
    let number = u.number;
    u.ring.free_after(taken, number);
    u.held.push_back((number, thing));
    u.bytes += l.total;
    if patient {
        // Threads that load in the background wait as before, or a frame would have to wait for what it doesn't need yet.
        u.hand_over();
        let fence = u.fence.clone();
        drop(all);
        wait(&fence, number);
        let gone = lock().as_mut().map(Uploads::tidy);
        drop(gone);
    } else {
        WANTED.fetch_max(number, AcqRel);
        OPEN.store(true, Release);
        if u.bytes >= ENOUGH {
            u.hand_over();
        }
    }
    Ok(true)
}

fn record(u: &mut Uploads, thing: &ID3D12Resource, desc: &D3D12_RESOURCE_DESC, l: &Layout, taken: Taken) -> windows::core::Result<()> {
    let (buffer, methods) = (u.buffer.clone(), u.methods);
    let list = u.list()?.as_raw();
    // SAFETY: the parts of the thing and their places in the buffer. New things are in the common state, from which a queue for
    // copies takes them into the right one by itself, and back.
    unsafe {
        if desc.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER {
            (methods.copy_buffer)(list, thing.as_raw(), 0, buffer.as_raw(), taken.at, l.total);
        } else {
            for (i, part) in l.parts.iter().enumerate() {
                let from = D3D12_PLACED_SUBRESOURCE_FOOTPRINT { Offset: taken.at + part.Offset, ..*part };
                (methods.copy_texture)(
                    list,
                    &place(thing, D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX, D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: i as u32 }),
                    0,
                    0,
                    0,
                    &place(&buffer, D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT, D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: from }),
                    std::ptr::null(),
                );
            }
        }
    }
    Ok(())
}

type Make = unsafe extern "system" fn(
    *const *mut c_void,
    usize,
    *const D3D12_RESOURCE_DESC,
    *const Content,
    *const u64,
    usize,
    usize,
    usize,
    usize,
    usize,
    usize,
    usize,
    usize,
    usize,
    *mut c_void,
    *mut c_void,
) -> usize;

#[allow(clippy::too_many_arguments)]
unsafe extern "system" fn make(
    out: *const *mut c_void,
    b: usize,
    desc: *const D3D12_RESOURCE_DESC,
    content: *const Content,
    size: *const u64,
    f: usize,
    g: usize,
    h: usize,
    i: usize,
    j: usize,
    k: usize,
    l: usize,
    m: usize,
    n: usize,
    device: *mut c_void,
    queue: *mut c_void,
) -> usize {
    if !content.is_null() && UPLOADS.on() {
        // SAFETY: the engine's own argument, which says where the memory is, or nothing.
        let placed = n != 0 && unsafe { *((n + HEAP) as *const usize) } != 0;
        CALL.set(Some(Call { out, desc, content, size, device, placed }));
    }
    // SAFETY: the game's function with its own arguments.
    let result = unsafe { transmute::<usize, Make>(ORIGINAL.load(Relaxed))(out, b, desc, content, size, f, g, h, i, j, k, l, m, n, device, queue) };
    CALL.set(None);
    result
}

/// The thing is there, and the engine is about to fill it.
unsafe extern "system" fn fill(_: &mut Registers) -> usize {
    let Some(call) = CALL.take() else { return 0 };
    match upload(&call) {
        Ok(true) => DONE.load(Relaxed),
        Ok(false) => 0,
        Err(e) => {
            static TOLD: AtomicBool = AtomicBool::new(false);
            if !TOLD.swap(true, Relaxed) {
                log!("uploads: {e}. The engine does it by itself");
            }
            0
        }
    }
}

/// The game's device, which lives as long as there are frames.
static DEVICE: AtomicUsize = AtomicUsize::new(0);

/// Ends the game if the graphics card was lost.
pub fn if_lost() {
    let device = DEVICE.load(Relaxed) as *mut std::ffi::c_void;
    // SAFETY: null or the living device, only borrowed.
    if let Some(device) = unsafe { ID3D12Device::from_raw_borrowed(&device) } {
        elden_common::lost::check(device);
    }
}

struct Queues;

impl Listener for Queues {
    fn device(&self, device: &ID3D12Device) {
        DEVICE.store(device.as_raw() as usize, Relaxed);
        if METHODS.get().is_none() {
            match learn(device) {
                Ok(methods) => _ = METHODS.set(methods),
                Err(e) => log!("uploads: no list for copies: {e}"),
            }
        }
    }

    /// Work for the card that could need new things: their copies have to be done before.
    fn before_execute(&self, queue: &ID3D12CommandQueue, _: &[Option<ID3D12CommandList>]) {
        if !OPEN.load(Acquire) && WANTED.load(Acquire) == 0 {
            return;
        }
        let mut all = lock();
        let Some(u) = all.as_mut() else { return };
        if OPEN.load(Relaxed) {
            u.hand_over();
        }
        let gone = u.tidy();
        let wanted = WANTED.load(Relaxed);
        // SAFETY: plain calls. Queues for copies get their work in order anyway.
        unsafe {
            if u.fence.GetCompletedValue() >= wanted {
                // Nobody has to wait for that one anymore.
                let _ = WANTED.compare_exchange(wanted, 0, AcqRel, Relaxed);
            } else if *queue != u.queue {
                let _ = queue.Wait(&u.fence, wanted);
            }
        }
        drop(all);
        drop(gone);
    }
}

/// Called by the main thread once per frame.
pub fn main_thread() {
    if MAIN.load(Relaxed) == 0 {
        // SAFETY: a plain call.
        MAIN.store(unsafe { GetCurrentThreadId() }, Relaxed);
    }
}

fn replace() -> Result<(), String> {
    let [make_at] = Pattern::new(MAKE).find_all(module::game())[..] else { return Err("the function isn't found".into()) };
    // SAFETY: inside of the game's code.
    let near = unsafe { std::slice::from_raw_parts(make_at as *const u8, 0x800) };
    let [fill_at] = Pattern::new(FILL).find_in(near)[..] else { return Err("the place in it isn't found".into()) };
    if !d3d12::listen_to_queues(&Queues) {
        return Err("Direct3D isn't found".into());
    }
    DONE.store(make_at + fill_at + RETURN, Relaxed);
    // SAFETY: the start of the function, and a whole instruction that only the check in front of it jumps to. At the other place the
    // function leaves with success, with everything as it is here.
    unsafe {
        hook::branch(make_at + fill_at + BEGIN, fill)?;
        hook::function_into(make_at, make as *const () as usize, &ORIGINAL)
    }
}

pub fn start() {
    match replace() {
        Ok(()) => log!("textures and buffers are filled without waiting"),
        Err(e) => log!("textures and buffers are filled as before: {e}"),
    }
}
