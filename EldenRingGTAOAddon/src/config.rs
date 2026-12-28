//! 从 addon 同目录的 `gtao.ini` 读取初始配置，并支持由中文设置面板写回。

use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Config {
    /// 主开关：是否启用 GTAO 着色器替换。
    pub enabled: bool,
    /// 是否与 twin 表记录的原版着色器长度严格匹配（推荐，保留游戏 AO 质量档位）。
    pub exact_twin_length: bool,
    /// 自定义模式下的原版着色器最小字节数。
    pub min_vanilla_bytes: u32,
    /// 四个 AO 变体的启用位掩码（bit0..3）。
    pub variant_mask: u8,
    /// 是否要求 PS 具备 ScreenSpaceAO2 的 DXBC 特征。
    pub verify_ao_signature: bool,
    /// 兼容旧配置：非严格模式下的长度匹配开关。
    pub match_by_length: bool,
    /// 追加诊断日志到 `gtao_addon.log`。
    pub logging: bool,
    pub log_path: PathBuf,
    /// 外部 twin 表（与 `ER**TW1` 格式一致），用于替换其它 AO pass。
    pub twins_file: Option<String>,
}

/// 画质档位预设（与中文面板下拉对应）。
pub const PROFILE_HIGH_ONLY: i32 = 0;
pub const PROFILE_ALL: i32 = 1;
pub const PROFILE_CUSTOM: i32 = 2;

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: true,
            exact_twin_length: true,
            min_vanilla_bytes: 9900,
            variant_mask: 0x0f,
            verify_ao_signature: true,
            match_by_length: true,
            logging: true,
            log_path: PathBuf::from("gtao_addon.log"),
            twins_file: None,
        }
    }
}

pub fn ini_path(dll_dir: &Path) -> PathBuf {
    dll_dir.join("gtao.ini")
}

fn parse_ini(dll_dir: &Path, cfg: &mut Config) {
    let path = ini_path(dll_dir);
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
                ("gtao", "exacttwinlength" | "onlyhighquality") => cfg.exact_twin_length = flag,
                ("gtao", "minvanillabytes" | "minoriginalbytes") => {
                    if let Ok(v) = value.parse::<u32>() {
                        cfg.min_vanilla_bytes = v;
                    }
                }
                ("gtao", "variantmask") => {
                    if let Ok(v) = u8::from_str_radix(value.trim_start_matches("0x"), 16) {
                        cfg.variant_mask = v;
                    }
                }
                ("gtao", "matchbylength") => cfg.match_by_length = flag,
                ("gtao", "verifyaosignature") => cfg.verify_ao_signature = flag,
                ("gtao", "logging" | "log") => cfg.logging = flag,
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

impl Config {
    pub fn load(dll_dir: &Path) -> Self {
        let mut cfg = Self::default();
        cfg.log_path = dll_dir.join("gtao_addon.log");
        parse_ini(dll_dir, &mut cfg);
        cfg
    }

    /// 将面板当前设置写回 `gtao.ini`，保留其它段和注释。
    pub fn save(&self, dll_dir: &Path, profile: i32) -> std::io::Result<()> {
        let path = ini_path(dll_dir);
        let existing = fs::read_to_string(&path).unwrap_or_default();
        let mut out = String::new();
        let mut in_gtao = false;
        let mut written = Vec::<&str>::new();

        for line in existing.lines() {
            let t = line.trim();
            if t.starts_with('[') && t.ends_with(']') {
                if in_gtao {
                    out.push_str(&self.gtao_keys(&mut written, profile));
                }
                in_gtao = t[1..t.len() - 1].trim().eq_ignore_ascii_case("gtao");
                out.push_str(line);
                out.push('\n');
                continue;
            }
            if in_gtao {
                if let Some((k, _)) = t.split_once('=') {
                    let key = k.trim().to_ascii_lowercase();
                    if matches!(
                        key.as_str(),
                        "enabled"
                            | "gtaovisibility"
                            | "exacttwinlength"
                            | "onlyhighquality"
                            | "minvanillabytes"
                            | "minoriginalbytes"
                            | "variantmask"
                            | "matchbylength"
                            | "verifyaosignature"
                            | "logging"
                            | "log"
                            | "profile"
                    ) {
                        continue;
                    }
                }
            }
            out.push_str(line);
            out.push('\n');
        }
        if in_gtao {
            out.push_str(&self.gtao_keys(&mut written, profile));
        } else {
            if !existing.is_empty() && !existing.ends_with('\n') {
                out.push('\n');
            }
            out.push_str("\n[GTAO]\n");
            out.push_str(&self.gtao_keys(&mut written, profile));
        }
        fs::write(&path, out)
    }

    fn gtao_keys(&self, written: &mut Vec<&str>, profile: i32) -> String {
        let mut s = String::new();
        let pairs: [(&str, String); 7] = [
            ("Enabled", self.enabled.to_string()),
            ("Profile", profile.to_string()),
            ("ExactTwinLength", self.exact_twin_length.to_string()),
            ("MinVanillaBytes", self.min_vanilla_bytes.to_string()),
            ("VariantMask", format!("0x{:02x}", self.variant_mask)),
            ("VerifyAoSignature", self.verify_ao_signature.to_string()),
            ("Logging", self.logging.to_string()),
        ];
        for (k, v) in pairs {
            s.push_str(&format!("{}={}\n", k, v));
            written.push(k);
        }
        s
    }
}
