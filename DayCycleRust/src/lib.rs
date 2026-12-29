//! DayCycle - Elden Ring day/night cycle speed (EldenRingModLoader / ME3 compatible).
//!
//! Writes `WorldAreaTime.time_passage_multiplier` (offset 0x38) every tick so the
//! day/night clock advances slower/faster without touching character actions,
//! AI or movement. Singleton is resolved via Dantelion2 (DLRF) reflection by
//! class name "WorldAreaTime" -- no hardcoded RVA, version-independent.
//!
//! Adapted for EldenRingModLoader: exports `DllMain`, `Load` and `ermokie`, all
//! gated by a single `OnceLock` so the worker thread starts exactly once no
//! matter which entry the loader uses. Original `DayCycle_Initialize` and
//! `DayCycle_Version` exports are preserved for ME3 compatibility.
//!
//! Config: `DayCycle.ini` next to the DLL (auto-created on first load).
//!   [DayCycle]
//!   Enabled=1          ; 1 = apply, 0 = leave game untouched
//!   DayScale=12.0      ; game default 24 (~2h day), 12 = ~4h day, 48 = ~1h day
//!   PollMs=100         ; write interval in ms
//!   Log=1              ; 1 = write DayCycle.log
//! Hot reload: edit & save the INI while the game runs; changes apply on next tick.

#![allow(non_snake_case)]

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use eldenring::cs::WorldAreaTime;
use fromsoftware_shared::FromStatic;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::System::LibraryLoader::GetModuleFileNameW;

const VERSION: &str = "1.0.1";

/// byte offset of `time_passage_multiplier` inside WorldAreaTime (verified from
/// the repr(C) layout: clock[16] + previous_tick_clock[16] + unk20/24[8] +
/// target_hour/minute/second[12] + unk34[4] = 0x38).
const MULTIPLIER_OFFSET: usize = 0x38;

#[derive(Clone, Debug)]
struct Config {
    enabled: bool,
    day_scale: f32,
    poll_ms: u64,
    log: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: true,
            // Neutral fallback: 24 is the game's observed default multiplier.
            // If INI parsing fails, leave the game at vanilla speed instead of
            // silently slowing it down.
            day_scale: 24.0,
            poll_ms: 100,
            log: true,
        }
    }
}

static WORKER_STARTED: OnceLock<()> = OnceLock::new();
static MODULE_HANDLE: OnceLock<usize> = OnceLock::new();

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default()
}

fn dll_dir(hmodule: usize) -> PathBuf {
    let mut buf = [0u16; 32768];
    let hmod = HMODULE(hmodule as *mut std::ffi::c_void);
    let len = unsafe { GetModuleFileNameW(Some(hmod), &mut buf) } as usize;
    let full = String::from_utf16_lossy(&buf[..len]);
    PathBuf::from(full)
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."))
}

fn log_line(dir: &PathBuf, enabled: bool, msg: &str) {
    if !enabled {
        return;
    }
    let path = dir.join("DayCycle.log");
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "[unix={}] {}", now_unix(), msg);
    }
}

fn default_ini_text() -> String {
    concat!(
        "; DayCycle config - Elden Ring day/night speed (EldenRingModLoader / ME3)\n",
        "; DayScale: game default is 24 (= vanilla ~2h day). HIGHER = faster.\n",
        ";           24 = vanilla, 12 = ~4h day, 48 = ~1h, 192 = ~15min.\n",
        ";           Only affects the day/night clock, NOT combat/AI/movement.\n",
        "; Save this file while the game runs to hot-reload.\n",
        "[DayCycle]\n",
        "Enabled=1\n",
        "DayScale=12.0\n",
        "PollMs=100\n",
        "Log=1\n"
    )
    .to_string()
}

fn load_config(dir: &PathBuf) -> (Config, bool) {
    let path = dir.join("DayCycle.ini");
    if !path.exists() {
        let _ = fs::write(&path, default_ini_text());
        return (Config::default(), true);
    }

    let mut cfg = Config::default();
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(_) => return (cfg, false),
    };

    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty()
            || line.starts_with(';')
            || line.starts_with('#')
            || line.starts_with('[')
        {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            match key.as_str() {
                "enabled" => cfg.enabled = val == "1" || val.eq_ignore_ascii_case("true"),
                "dayscale" => {
                    match val.parse::<f32>() {
                        Ok(x) if x.is_finite() && x > 0.0 && x <= 100000.0 => {
                            cfg.day_scale = x;
                        }
                        Ok(x) => {
                            // Loud rejection: never silently fall back to default.
                            log_line(
                                dir,
                                true,
                                &format!("WARN: DayScale={} out of range (0, 100000] - IGNORED", x),
                            );
                        }
                        Err(_) => {
                            log_line(
                                dir,
                                true,
                                &format!("WARN: DayScale='{}' is not a number - IGNORED", val),
                            );
                        }
                    }
                }
                "pollms" => {
                    if let Ok(x) = val.parse::<u64>() {
                        cfg.poll_ms = x.clamp(10, 5000);
                    }
                }
                "log" => cfg.log = val == "1" || val.eq_ignore_ascii_case("true"),
                _ => {}
            }
        }
    }
    (cfg, false)
}

/// Resolve WorldAreaTime via DLRF reflection and write the multiplier field.
/// Returns (original_value, readback_value), or None if the singleton is not
/// available yet (game still initializing). `original` is read before our first
/// write so we can verify the game's default multiplier from the log.
unsafe fn apply_scale(scale: f32) -> Option<(f32, f32)> {
    // instance_mut resolves by class name "WorldAreaTime" through the Dantelion2
    // singleton reflection map. It returns Err while the game hasn't created it.
    let wat = WorldAreaTime::instance_mut().ok()?;
    let base = wat as *mut WorldAreaTime as *mut u8;
    let slot = base.add(MULTIPLIER_OFFSET) as *mut f32;
    // Volatile access: the game may read this field from another thread.
    let original = std::ptr::read_volatile(slot);
    std::ptr::write_volatile(slot, scale);
    let readback = std::ptr::read_volatile(slot);
    Some((original, readback))
}

fn worker(hmodule: usize) {
    let dir = dll_dir(hmodule);
    let ini_path = dir.join("DayCycle.ini");

    let (mut cfg, created) = load_config(&dir);
    log_line(
        &dir,
        cfg.log,
        &format!(
            "DayCycle v{} started. dir={:?} created_ini={} enabled={} day_scale={} poll_ms={}",
            VERSION, dir, created, cfg.enabled, cfg.day_scale, cfg.poll_ms
        ),
    );
    if created {
        log_line(
            &dir,
            cfg.log,
            "Default DayCycle.ini written. Edit DayScale and save to apply.",
        );
    }

    // Track INI mtime for hot reload.
    let mut last_mtime = fs::metadata(&ini_path).and_then(|m| m.modified()).ok();

    let mut last_status: Option<(bool, f32)> = None; // (enabled, scale) last logged
    let mut singleton_warned = false;
    let mut baseline_logged = false;
    let mut last_warn = Instant::now() - Duration::from_secs(60);

    loop {
        // Hot reload: re-read INI whenever its mtime changes.
        let cur_mtime = fs::metadata(&ini_path).and_then(|m| m.modified()).ok();
        if cur_mtime != last_mtime {
            let new_cfg = load_config(&dir).0;
            if new_cfg.day_scale != cfg.day_scale
                || new_cfg.enabled != cfg.enabled
                || new_cfg.log != cfg.log
                || new_cfg.poll_ms != cfg.poll_ms
            {
                log_line(
                    &dir,
                    cfg.log || new_cfg.log,
                    &format!(
                        "reload: enabled={} day_scale={} poll_ms={} log={}",
                        new_cfg.enabled, new_cfg.day_scale, new_cfg.poll_ms, new_cfg.log
                    ),
                );
                cfg = new_cfg;
                last_status = None; // force one status log after reload
            }
            last_mtime = cur_mtime;
        }

        if cfg.enabled {
            // SAFETY: called from our own worker thread; we only touch a single
            // f32 field via a validated pointer from DLRF reflection.
            match unsafe { apply_scale(cfg.day_scale) } {
                Some((original, readback)) => {
                    if !baseline_logged {
                        log_line(
                            &dir,
                            cfg.log,
                            &format!(
                                "WorldAreaTime baseline (+0x38): game_default={} -> writing={} (readback={})",
                                original, cfg.day_scale, readback
                            ),
                        );
                        baseline_logged = true;
                    }
                    if !singleton_warned {
                        log_line(
                            &dir,
                            cfg.log,
                            &format!(
                                "WorldAreaTime resolved OK (+0x38). wrote={} readback={}",
                                cfg.day_scale, readback
                            ),
                        );
                        singleton_warned = true;
                    }
                    let key = (cfg.enabled, cfg.day_scale);
                    if last_status != Some(key) {
                        log_line(
                            &dir,
                            cfg.log,
                            &format!("applied: enabled={} day_scale={}", cfg.enabled, cfg.day_scale),
                        );
                        last_status = Some(key);
                    }
                }
                None => {
                    // Singleton not ready yet (game still loading). Warn at most once/minute.
                    if last_warn.elapsed() >= Duration::from_secs(60) {
                        log_line(
                            &dir,
                            cfg.log,
                            "WorldAreaTime not available yet (waiting for DLRF init)...",
                        );
                        last_warn = Instant::now();
                    }
                }
            }
        } else if last_status != Some((false, cfg.day_scale)) {
            log_line(&dir, cfg.log, "disabled: leaving game time untouched");
            last_status = Some((false, cfg.day_scale));
        }

        std::thread::sleep(Duration::from_millis(cfg.poll_ms));
    }
}

fn start_worker(hmodule: usize) {
    if WORKER_STARTED.set(()).is_ok() {
        std::thread::Builder::new()
            .name("DayCycle".to_string())
            .spawn(move || worker(hmodule))
            .ok();
    }
}

fn start_via_loader() {
    let hmodule = MODULE_HANDLE.get().copied().unwrap_or(0);
    start_worker(hmodule);
}

/// Windows loader entry: EldenRingModLoader calls LoadLibraryA, which reaches DllMain.
#[no_mangle]
pub extern "system" fn DllMain(hmodule: usize, reason: u32, _reserved: usize) -> bool {
    const DLL_PROCESS_ATTACH: u32 = 1;
    if reason == DLL_PROCESS_ATTACH {
        let _ = MODULE_HANDLE.set(hmodule);
        start_worker(hmodule);
    }
    true
}

/// EldenRingModLoader / Mod Engine 2 custom export entry.
#[no_mangle]
pub extern "C" fn Load() {
    start_via_loader();
}

/// Legacy techiew loader custom export entry.
#[no_mangle]
pub extern "C" fn ermokie() {
    start_via_loader();
}

/// Optional ME3-style initializer (harmless if the loader doesn't call it).
#[no_mangle]
pub extern "C" fn DayCycle_Initialize() -> bool {
    start_via_loader();
    true
}

#[no_mangle]
pub extern "C" fn DayCycle_Version() -> u32 {
    1_00_00 // 1.0.0 encoded
}
