//! The log file next to the DLL, overwritten on each launch. Lines go to a buffer and a background thread writes them,
//! so that logging can't cause a hitch of its own.
use std::{fs::File, io::Write, path::Path, sync::Mutex, time::Duration};

static BUFFER: Mutex<String> = Mutex::new(String::new());
static FILE: Mutex<Option<File>> = Mutex::new(None);

pub fn init(path: &Path) {
    let Ok(file) = File::create(path) else { return };
    *FILE.lock().unwrap_or_else(|e| e.into_inner()) = Some(file);
    std::thread::spawn(|| {
        loop {
            std::thread::sleep(Duration::from_millis(500));
            flush();
        }
    });
}

/// Writes what is waiting. Also called when the game is about to crash, so it must not block.
pub fn flush() {
    let Ok(mut file) = FILE.try_lock() else { return };
    let Some(file) = file.as_mut() else { return };
    let Ok(mut buffer) = BUFFER.try_lock() else { return };
    let text = std::mem::take(&mut *buffer);
    drop(buffer);
    if !text.is_empty() {
        let _ = file.write_all(text.as_bytes());
        let _ = file.flush();
    }
}

pub fn write(text: &str) {
    BUFFER.lock().unwrap_or_else(|e| e.into_inner()).push_str(text);
}

pub fn line(text: std::fmt::Arguments) {
    write(&format!("{:9.3} {text}\n", crate::time::since_start()));
}

#[macro_export]
macro_rules! log {
    ($($arg:tt)*) => { $crate::log::line(format_args!($($arg)*)) };
}
