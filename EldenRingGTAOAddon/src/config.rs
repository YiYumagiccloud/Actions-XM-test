//! 从 addon 同目录的 `ERRE.ini` 读取初始配置，并支持由中文设置面板写回。
//!
//! 同时兼容 FSS `NativeDLSS.ini` 的 `[Graphics]` 键名（RemoveGlossClamp、
//! ShadowDepth32、ShadowDepthBiasScale、ShadowCasterCull）。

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
    /// 四个 AO 变体的启用位掩码（bit0..3，语义顺序：基础/带法线/重投影/带法线+重投影）。
    pub variant_mask: u8,
    /// 是否要求 PS 具备 ScreenSpaceAO2 的 DXBC 特征。
    pub verify_ao_signature: bool,
    /// 兼容旧配置：非严格模式下的长度匹配开关。
    pub match_by_length: bool,
    /// 追加诊断日志到 `ERRE.log`（默认关闭，需要排查时在面板或 ini 中开启）。
    pub logging: bool,
    pub log_path: PathBuf,
    /// 外部 twin 表（与 `ER**TW1` 格式一致），用于替换其它 AO pass。
    pub twins_file: Option<String>,
    /// 高光截断移除（替换 29 个 GXLightAcc_* 光照累加 PS）。
    pub remove_gloss_clamp: bool,
    /// 阴影深度 32 位（R16_TYPELESS -> R32_TYPELESS，实验性，需重载关卡）。
    pub shadow_depth32: bool,
    /// 深度偏置缩放（1.0 = 不修改）。
    pub shadow_depth_bias_scale: f32,
    /// 阴影投射体剔除模式：-1 = 不修改，0 = none，1 = front，2 = back。
    pub shadow_caster_cull: i32,
    /// POM 视差材质实验（固定参数、固定材质表；默认开启用于验证，不可行会整体移除）。
    pub pom_enabled: bool,
    pub pom_depth: f32,
    pub pom_anchor: f32,
    pub pom_max_steps: u32,
    pub pom_min_steps: u32,
    pub pom_fade_start: f32,
    pub pom_fade_end: f32,
    pub pom_tex_w: f32,
    pub pom_tex_h: f32,
    /// 可选材质名过滤（逗号分隔；留空表示全部 400 个 POM 变体）。
    pub pom_materials: Option<String>,
}

/// 画质档位预设（与中文面板下拉对应）。
pub const PROFILE_HIGH_ONLY: i32 = 0;
pub const PROFILE_ALL: i32 = 1;
pub const PROFILE_CUSTOM: i32 = 2;

const GTAO_KEYS: &[&str] = &[
    "enabled",
    "gtaovisibility",
    "exacttwinlength",
    "onlyhighquality",
    "minvanillabytes",
    "minoriginalbytes",
    "variantmask",
    "matchbylength",
    "verifyaosignature",
    "logging",
    "log",
    "profile",
    "removeglossclamp",
];

const SHADOW_KEYS: &[&str] = &[
    "shadowdepth32",
    "shadowdepthbiasscale",
    "shadowdepth32biasscale",
    "shadowcastercull",
];

const POM_KEYS: &[&str] = &[
    "enabled",
    "depth",
    "anchor",
    "maxsteps",
    "minsteps",
    "fadestart",
    "fadeend",
    "texwidth",
    "texheight",
    "materials",
];

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: true,
            exact_twin_length: true,
            min_vanilla_bytes: 9900,
            variant_mask: 0x0f,
            verify_ao_signature: true,
            match_by_length: true,
            logging: false,
            log_path: PathBuf::from("ERRE.log"),
            twins_file: None,
            remove_gloss_clamp: true,
            shadow_depth32: false,
            shadow_depth_bias_scale: 1.0,
            shadow_caster_cull: -1,
            pom_enabled: true,
            pom_depth: 0.035,
            pom_anchor: 0.5,
            pom_max_steps: 20,
            pom_min_steps: 8,
            pom_fade_start: 8.0,
            pom_fade_end: 16.0,
            pom_tex_w: 1024.0,
            pom_tex_h: 1024.0,
            pom_materials: None,
        }
    }
}

pub fn ini_path(dll_dir: &Path) -> PathBuf {
    dll_dir.join("ERRE.ini")
}

fn parse_bool(value: &str) -> bool {
    matches!(
        value.to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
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
            let flag = parse_bool(value);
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
                ("gtao" | "graphics", "removeglossclamp") => cfg.remove_gloss_clamp = flag,
                ("shadow" | "graphics", "shadowdepth32") => cfg.shadow_depth32 = flag,
                ("shadow" | "graphics", "shadowdepthbiasscale" | "shadowdepth32biasscale") => {
                    if let Ok(v) = value.parse::<f32>() {
                        if v.is_finite() {
                            cfg.shadow_depth_bias_scale = v.clamp(0.0, 2.0);
                        }
                    }
                }
                ("shadow" | "graphics", "shadowcastercull") => {
                    if let Ok(v) = value.parse::<i32>() {
                        cfg.shadow_caster_cull = v.clamp(-1, 2);
                    }
                }
                ("pom", "enabled") => cfg.pom_enabled = flag,
                ("pom", "depth") => {
                    if let Ok(v) = value.parse::<f32>() {
                        if v.is_finite() {
                            cfg.pom_depth = v.clamp(0.0, 1.0);
                        }
                    }
                }
                ("pom", "anchor") => {
                    if let Ok(v) = value.parse::<f32>() {
                        if v.is_finite() {
                            cfg.pom_anchor = v.clamp(0.0, 1.0);
                        }
                    }
                }
                ("pom", "maxsteps") => {
                    if let Ok(v) = value.parse::<u32>() {
                        cfg.pom_max_steps = v.clamp(4, 32);
                    }
                }
                ("pom", "minsteps") => {
                    if let Ok(v) = value.parse::<u32>() {
                        cfg.pom_min_steps = v.clamp(4, 32);
                    }
                }
                ("pom", "fadestart") => {
                    if let Ok(v) = value.parse::<f32>() {
                        if v.is_finite() {
                            cfg.pom_fade_start = v.clamp(0.0, 64.0);
                        }
                    }
                }
                ("pom", "fadeend") => {
                    if let Ok(v) = value.parse::<f32>() {
                        if v.is_finite() {
                            cfg.pom_fade_end = v.clamp(0.0, 64.0);
                        }
                    }
                }
                ("pom", "texwidth") => {
                    if let Ok(v) = value.parse::<f32>() {
                        if v.is_finite() {
                            cfg.pom_tex_w = v.clamp(1.0, 16384.0);
                        }
                    }
                }
                ("pom", "texheight") => {
                    if let Ok(v) = value.parse::<f32>() {
                        if v.is_finite() {
                            cfg.pom_tex_h = v.clamp(1.0, 16384.0);
                        }
                    }
                }
                ("pom", "materials") => {
                    if !value.is_empty() {
                        cfg.pom_materials = Some(value.to_string());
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
        cfg.log_path = dll_dir.join("ERRE.log");
        parse_ini(dll_dir, &mut cfg);
        cfg
    }

    /// 将面板当前设置写回 `ERRE.ini`，保留其它段和注释。
    pub fn save(&self, dll_dir: &Path, profile: i32) -> std::io::Result<()> {
        let path = ini_path(dll_dir);
        let existing = fs::read_to_string(&path).unwrap_or_default();
        let out = rewrite_section(&existing, "gtao", &self.gtao_keys(profile), GTAO_KEYS);
        let out = rewrite_section(&out, "shadow", &self.shadow_keys(), SHADOW_KEYS);
        let out = rewrite_section(&out, "pom", &self.pom_keys(), POM_KEYS);
        fs::write(&path, out)
    }

    fn gtao_keys(&self, profile: i32) -> String {
        let mut s = String::new();
        let pairs: [(&str, String); 8] = [
            ("Enabled", self.enabled.to_string()),
            ("Profile", profile.to_string()),
            ("ExactTwinLength", self.exact_twin_length.to_string()),
            ("MinVanillaBytes", self.min_vanilla_bytes.to_string()),
            ("VariantMask", format!("0x{:02x}", self.variant_mask)),
            ("VerifyAoSignature", self.verify_ao_signature.to_string()),
            ("Logging", self.logging.to_string()),
            ("RemoveGlossClamp", self.remove_gloss_clamp.to_string()),
        ];
        for (k, v) in pairs {
            s.push_str(&format!("{}={}\n", k, v));
        }
        s
    }

    fn shadow_keys(&self) -> String {
        format!(
            "ShadowDepth32={}\nShadowDepthBiasScale={:.2}\nShadowCasterCull={}\n",
            self.shadow_depth32, self.shadow_depth_bias_scale, self.shadow_caster_cull
        )
    }

    fn pom_keys(&self) -> String {
        format!(
            "Enabled={}\nDepth={:.5}\nAnchor={:.5}\nMaxSteps={}\nMinSteps={}\nFadeStart={:.5}\nFadeEnd={:.5}\nTexWidth={:.0}\nTexHeight={:.0}\nMaterials={}\n",
            self.pom_enabled,
            self.pom_depth,
            self.pom_anchor,
            self.pom_max_steps,
            self.pom_min_steps,
            self.pom_fade_start,
            self.pom_fade_end,
            self.pom_tex_w,
            self.pom_tex_h,
            self.pom_materials.as_deref().unwrap_or("")
        )
    }
}

/// 重写指定段：删除该段中的已知键（保留注释和其它键），并在段首写入新键。
fn rewrite_section(existing: &str, section: &str, new_keys: &str, known: &[&str]) -> String {
    let mut out = String::new();
    let mut in_target = false;
    let mut inserted = false;
    let mut found_section = false;

    for line in existing.lines() {
        let t = line.trim();
        if t.starts_with('[') && t.ends_with(']') {
            if in_target && !inserted {
                out.push_str(new_keys);
                inserted = true;
            }
            let name = t[1..t.len() - 1].trim();
            in_target = name.eq_ignore_ascii_case(section);
            if in_target {
                found_section = true;
                out.push_str(line);
                out.push('\n');
                out.push_str(new_keys);
                inserted = true;
                continue;
            }
            out.push_str(line);
            out.push('\n');
            continue;
        }
        if in_target {
            if !t.is_empty() && !t.starts_with(';') && !t.starts_with('#') {
                if let Some((k, _)) = t.split_once('=') {
                    let key = k.trim().to_ascii_lowercase();
                    if known.iter().any(|x| *x == key) {
                        continue;
                    }
                }
            }
            out.push_str(line);
            out.push('\n');
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }

    if !found_section {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push('[');
        out.push_str(section);
        out.push_str("]\n");
        out.push_str(new_keys);
    } else if in_target && !inserted {
        out.push_str(new_keys);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_and_parses_new_keys() {
        let dir = std::env::temp_dir().join("gtao_cfg_test");
        let _ = fs::create_dir_all(&dir);
        let mut cfg = Config::default();
        cfg.remove_gloss_clamp = false;
        cfg.shadow_depth32 = true;
        cfg.shadow_depth_bias_scale = 0.5;
        cfg.shadow_caster_cull = 0;
        cfg.save(&dir, PROFILE_HIGH_ONLY).unwrap();
        let text = fs::read_to_string(ini_path(&dir)).unwrap();
        let mut parsed = Config::default();
        parse_ini(&dir, &mut parsed);
        assert!(!parsed.remove_gloss_clamp);
        assert!(parsed.shadow_depth32);
        assert!((parsed.shadow_depth_bias_scale - 0.5).abs() < 1e-6);
        assert_eq!(parsed.shadow_caster_cull, 0);
        // 再次保存不应重复段
        cfg.save(&dir, PROFILE_HIGH_ONLY).unwrap();
        let text2 = fs::read_to_string(ini_path(&dir)).unwrap();
        assert_eq!(text, text2);
        let _ = fs::remove_dir_all(&dir);
    }
}
