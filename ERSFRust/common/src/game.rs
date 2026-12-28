//! Running with the game: once per frame, at a chosen point of it.
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::atomic::{AtomicBool, AtomicU32, Ordering},
    time::{Duration, Instant},
};

use eldenring::{
    cs::{CSNowLoadingHelper, CSTaskGroupIndex, CSTaskImp},
    fd4::FD4TaskData,
    util::system::SystemInitError,
};
use fromsoftware_shared::{FromStatic, SharedTaskImpExt};

const TASK_SYSTEM_TIMEOUT: Duration = Duration::from_secs(180);

/// Waits for the game's task system. Not to be called on the game's main thread, which creates it.
pub fn wait_for_tasks() -> Option<&'static CSTaskImp> {
    let start = Instant::now();
    loop {
        // Panics on game versions the eldenring crate doesn't know.
        match catch_unwind(|| CSTaskImp::wait_for_instance(Duration::from_secs(1))) {
            Ok(Ok(tasks)) => return Some(tasks),
            Ok(Err(SystemInitError::Timeout)) => {}
            // Also what it says before the game has created its first object.
            Ok(Err(SystemInitError::InvalidRva)) => std::thread::sleep(Duration::from_millis(50)),
            Err(_) => return None,
        }
        if start.elapsed() > TASK_SYSTEM_TIMEOUT {
            crate::log!("the game's task system didn't appear within {TASK_SYSTEM_TIMEOUT:?}");
            return None;
        }
    }
}

/// Whether the player can't act yet, because the game loads. True as well while the game has no loading screens yet. The first
/// call takes a while, and mustn't come before the game's task system is there.
pub fn loading() -> bool {
    /// Set as soon as the loading screen is over.
    const DONE: usize = 0xED;
    let Ok(helper) = CSNowLoadingHelper::instance_ptr() else { return true };
    // SAFETY: a flag within the living object, which some thread of the game may change at any time.
    unsafe { !helper.cast::<u8>().add(DONE).cast::<AtomicBool>().as_ref().is_some_and(|done| done.load(Ordering::Relaxed)) }
}

/// Runs `work` in every frame on the game's main thread, in the given group of the game's tasks. If it panics three
/// times, it is not run again; the game goes on.
pub fn on_frame(tasks: &CSTaskImp, group: CSTaskGroupIndex, mut work: impl FnMut(f32) + Send + Sync + 'static) {
    let failures = AtomicU32::new(0);
    let handle = tasks.run_recurring(
        move |data: &FD4TaskData| {
            if failures.load(Ordering::Relaxed) < 3 && catch_unwind(AssertUnwindSafe(|| work(data.delta_time.time))).is_err() {
                failures.fetch_add(1, Ordering::Relaxed);
            }
        },
        group,
    );
    // Dropping the handle would cancel the task.
    std::mem::forget(handle);
}
