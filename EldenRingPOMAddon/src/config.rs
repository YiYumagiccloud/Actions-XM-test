//! 读取 addon 同目录的 `EldenRingPOM.ini`，并支持由设置面板写回。
//!
//! 仅保留 POM 本身相关的少量选项：总开关、固定材质档位、匹配策略与日志。

use std::fs;
use std::path::{Path, PathBuf};

/// 固定材质档位：0 = 浅浮雕（砖石），1 = 标准（岩石/地面），2 = 强烈（洞穴/粗石）。
pub const PROFILE_CONSERVATIVE: i32 = 0;
pub const PROFILE_STANDARD: i32 = 1;
pub const PROFILE_STRONG: i32 = 2;

#[derive(Debug, Clone)]
pub struct Config {
    /// 主开关：是否启用固定材质 POM 替换。
    pub enabled: bool,
    /// 固定材质档位 0..=2。
    pub profile: i32,
    /// 要求原版着色器长度与表中记录的 `original_len` 完全一致。
    pub exact_length: bool,
    /// ILDN 名称缺失或未命中时，允许按唯一长度回退匹配。
    pub match_by_length: bool,
    /// 追加诊断日志到 `EldenRingPOM.log`。
    pub logging: bool,
    pub log_path: PathBuf,
    /// 外部替换表（`ERPOMFX1` 格式），文件名相对 addon 所在目录。
    pub table_file: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: true,
            profile: PROFILE_STANDARD,
            exact_length: true,
            match_by_length: true,
            logging: false,
            log_path: PathBuf::from("EldenRingPOM.log"),
            table_file: None,
        }
    }
}

pub fn ini_path(dll_dir: &Path) -> PathBuf {
    dll_dir.join("EldenRingPOM.ini")
}

fn parse_bool(value: &str) -> bool {
    matches!(
        value.to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

fn parse_profile(value: &str) -> Option<i32> {
    match value.to_ascii_lowercase().as_str() {
        "0" | "conservative" | "shallow" | "masonry" => Some(PROFILE_CONSERVATIVE),
        "1" | "standard" | "normal" => Some(PROFILE_STANDARD),
        "2" | "strong" | "deep" => Some(PROFILE_STRONG),
        _ => value
            .parse::<i32>()
            .ok()
            .map(|v| v.clamp(PROFILE_CONSERVATIVE, PROFILE_STRONG)),
    }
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
                ("pom" | "pomstudio" | "graphics", "enabled") => cfg.enabled = flag,
                ("pom" | "pomstudio" | "graphics", "profile" | "materialprofile") => {
                    if let Some(v) = parse_profile(value) {
                        cfg.profile = v;
                    }
                }
                ("pom", "exactlength" | "matchexactlength" | "exacttwinlength") => {
                    cfg.exact_length = flag
                }
                ("pom", "matchbylength") => cfg.match_by_length = flag,
                ("pom", "logging" | "log") => cfg.logging = flag,
                ("compat" | "table", "tablefile" | "shadertable" | "pomfile") => {
                    if !value.is_empty() {
                        cfg.table_file = Some(value.to_string());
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
        cfg.log_path = dll_dir.join("EldenRingPOM.log");
        parse_ini(dll_dir, &mut cfg);
        cfg
    }

    /// 将当前设置写回 `EldenRingPOM.ini`，保留其它段与注释。
    pub fn save(&self, dll_dir: &Path) -> std::io::Result<()> {
        let path = ini_path(dll_dir);
        let existing = fs::read_to_string(&path).unwrap_or_default();
        let out = rewrite_section(&existing, "POM", &self.pom_keys(), POM_KEYS);
        fs::write(&path, out)
    }

    fn pom_keys(&self) -> String {
        format!(
            "Enabled={}\nProfile={}\nExactLength={}\nMatchByLength={}\nLogging={}\n",
            self.enabled,
            self.profile,
            self.exact_length,
            self.match_by_length,
            self.logging
        )
    }
}

const POM_KEYS: &[&str] = &[
    "enabled",
    "profile",
    "materialprofile",
    "exactlength",
    "matchexactlength",
    "exacttwinlength",
    "matchbylength",
    "logging",
    "log",
];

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
    fn loads_and_saves_pom_keys() {
        let dir = std::env::temp_dir().join("pom_cfg_test");
        let _ = fs::create_dir_all(&dir);
        let _ = fs::remove_file(ini_path(&dir));
        let mut cfg = Config::default();
        cfg.enabled = true;
        cfg.profile = PROFILE_STRONG;
        cfg.exact_length = false;
        cfg.logging = true;
        cfg.save(&dir).unwrap();

        let mut parsed = Config::default();
        parse_ini(&dir, &mut parsed);
        assert!(parsed.enabled);
        assert_eq!(parsed.profile, PROFILE_STRONG);
        assert!(!parsed.exact_length);
        assert!(parsed.logging);
        assert!(parsed.match_by_length);

        let text = fs::read_to_string(ini_path(&dir)).unwrap();
        cfg.save(&dir).unwrap();
        let text2 = fs::read_to_string(ini_path(&dir)).unwrap();
        assert_eq!(text, text2);
        let _ = fs::remove_dir_all(&dir);
    }
}
