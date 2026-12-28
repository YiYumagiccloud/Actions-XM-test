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
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: true,
            match_by_length: true,
            verify_ao_signature: true,
            logging: false,
            log_path: PathBuf::from("gtao_rust.log"),
        }
    }
}

impl Config {
    pub fn load(dll_dir: &Path) -> Self {
        let mut cfg = Self::default();
        cfg.log_path = dll_dir.join("gtao_rust.log");
        let path = dll_dir.join("gtao.ini");
        let Ok(text) = fs::read_to_string(&path) else {
            return cfg;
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
            if section != "gtao" {
                continue;
            }
            if let Some((key, value)) = line.split_once('=') {
                let key = key.trim().to_ascii_lowercase();
                let value = value.trim().to_ascii_lowercase();
                let flag = matches!(value.as_str(), "1" | "true" | "yes" | "on");
                match key.as_str() {
                    "enabled" | "gtaovisibility" => cfg.enabled = flag,
                    "matchbylength" => cfg.match_by_length = flag,
                    "verifyaosignature" => cfg.verify_ao_signature = flag,
                    "logging" | "log" => cfg.logging = flag,
                    _ => {}
                }
            }
        }
        cfg
    }
}
