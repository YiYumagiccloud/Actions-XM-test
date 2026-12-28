//! When the graphics card is lost, the game doesn't notice. It goes on behind a picture that stands still and takes more and more
//! memory, since nothing comes back from the card any more. This ends it with a word about the reason.
use std::time::Duration;

use windows::{
    Win32::{
        Foundation::{ERROR_ALREADY_EXISTS, GetLastError},
        Graphics::{
            Direct3D12::ID3D12Device,
            Dxgi::{CreateDXGIFactory1, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, DXGI_QUERY_VIDEO_MEMORY_INFO, IDXGIAdapter3, IDXGIFactory4},
        },
        System::Threading::{CreateMutexW, GetCurrentProcess, TerminateProcess},
        UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MB_TOPMOST, MessageBoxW},
    },
    core::HSTRING,
};

use crate::{log, module};

/// How long the message waits for somebody, who may not see it behind a picture that fills the screen.
const PATIENCE: Duration = Duration::from_secs(30);

/// Called by the thread that shows the pictures, now and then. Doesn't come back if the card is lost.
pub fn check(device: &ID3D12Device) {
    // SAFETY: a plain call.
    let Err(reason) = (unsafe { device.GetDeviceRemovedReason() }) else { return };
    let code = reason.code().0;
    log!("the graphics card was lost: {code:#010X}, {}", memory(device).unwrap_or_default());
    log::flush();
    // Two of the mods may notice. One message is enough.
    let name = HSTRING::from(format!("EldenCardLost{}", std::process::id()));
    // SAFETY: plain calls. The mutex stays until the process ends.
    let first = unsafe {
        let made = CreateMutexW(None, false, &name);
        let first = made.is_ok() && GetLastError() != ERROR_ALREADY_EXISTS;
        std::mem::forget(made);
        first
    };
    if first {
        std::thread::spawn(|| {
            std::thread::sleep(PATIENCE);
            end();
        });
        let file = module::own_path().with_extension("log");
        let file = file.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
        let text = format!(
            "The graphics card stopped working for the game ({code:#010X}). Elden Ring can't go on after that and closes now.\n\n\
             Usually this is the graphics driver or too little video memory. {file} says how much of it was in use."
        );
        // SAFETY: two texts that live until the call comes back.
        unsafe { MessageBoxW(None, &HSTRING::from(text), &HSTRING::from("ELDEN RING"), MB_OK | MB_ICONERROR | MB_TOPMOST | MB_SETFOREGROUND) };
        end();
    }
    loop {
        std::thread::sleep(PATIENCE);
    }
}

/// The game's own way out waits for the card, which will never answer.
fn end() {
    // SAFETY: a plain call.
    let _ = unsafe { TerminateProcess(GetCurrentProcess(), 1) };
}

fn memory(device: &ID3D12Device) -> Option<String> {
    let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
    // SAFETY: plain calls.
    unsafe {
        let factory: IDXGIFactory4 = CreateDXGIFactory1().ok()?;
        let adapter: IDXGIAdapter3 = factory.EnumAdapterByLuid(device.GetAdapterLuid()).ok()?;
        adapter.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info).ok()?;
    }
    Some(format!("{} of {} MB video memory in use", info.CurrentUsage >> 20, info.Budget >> 20))
}
