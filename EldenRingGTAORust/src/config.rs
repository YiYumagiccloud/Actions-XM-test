//! Minimal INI configuration loaded from `gtao.ini` next to this DLL.

use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Config {
    /// Master switch for the GTAO PSO replacement.
    pub enabled: bool,
    /// Match vanilla AO PS by its original bytecode length (twin record field `original_len`).
    pub match_by_length: bool,
    /// Require the PS to look like the game's ScreenSpaceAO2* shader (DXBC + ILDN/HASH/STAT).
    pub verify_ao_signature: bool,
    /// Append diagnostics to `gtao_rust.log` next to the DLL.
    pub logging: bool,
    pub log_path: PathBuf,
    /// Optional DLL in the same directory to load before the system d3d12.dll
    /// (e.g. a ReShade DLL renamed to `ReShade64.dll` so its hooks settle first).
    pub preload_dll: Option<String>,
    /// Optional external shader-twin table (same `ER**TW1` format) overriding
    /// the embedded GTAO table, so other AO passes can be swapped without rebuilding.
    pub twins_file: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: true,
            match_by_length: true,
            verify_ao_signature: true,
            logging: false,
            log_path: PathBuf::from("gtao_rust.log"),
            preload_dll: None,
            twins_file: None,
        }
    }
}

fn parse_ini(dll_dir: &Path, cfg: &mut Config) {
    let path = dll_dir.join("gtao.ini");
    let Ok(text) = fs::read_to_string(&path) else {
        return;
    };

    let mut section = String::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].trim().to_ascii_lowercase();
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            let key = key.trim().to_ascii_lowercase();
            let value = value.trim();
            let flag = matches!(value.to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on");
            match (section.as_str(), key.as_str()) {
                ("gtao", "enabled" | "gtaovisibility") => cfg.enabled = flag,
                ("gtao", "matchbylength") => cfg.match_by_length = flag,
                ("gtao", "verifyaosignature") => cfg.verify_ao_signature = flag,
                ("gtao", "logging" | "log") => cfg.logging = flag,
                ("compat" | "reshade", "preload" | "predll" | "preloaddll") => {
                    if !value.is_empty() {
                        cfg.preload_dll = Some(value.to_string());
                    }
                }
                ("compat" | "twins", "twinsfile" | "twins" | "shadertable") => {
                    if !value.is_empty() {
                        cfg.twins_file = Some(value.to_string());
                    }
                }
                _ => {}
            }
        }
    }
}

/// Lightweight early read used before the logger is initialized, so a
/// preloaded ReShade DLL can install its hooks before we forward to System32.
pub fn early_preload(dll_dir: &Path) -> Option<String> {
    let mut cfg = Config::default();
    parse_ini(dll_dir, &mut cfg);
    cfg.preload_dll
}

impl Config {
    pub fn load(dll_dir: &Path) -> Self {
        let mut cfg = Self::default();
        cfg.log_path = dll_dir.join("gtao_rust.log");
        parse_ini(dll_dir, &mut cfg);
        cfg
    }
}
