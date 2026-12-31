//! 从 addon 同目录的 `EldenRingContactShadow.ini` 读取初始配置，并支持面板写回。

use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Config {
    /// 是否启用接触阴影着色器替换。
    pub enabled: bool,
    /// 追加诊断日志到 `EldenRingContactShadow.log`。
    pub logging: bool,
    pub log_path: PathBuf,
    /// 可选外部替换表（同 `ERCS_TW1` 格式），留空使用内嵌表。
    pub twins_file: Option<String>,
    /// 调试视图：替换为黑白诊断条码着色器（读回屏幕尺寸/深度/映射误差）。
    pub debug_view: bool,
}

const KEYS: &[&str] = &["enabled", "logging", "twinsfile", "debugview"];

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: true,
            logging: false,
            log_path: PathBuf::from("EldenRingContactShadow.log"),
            twins_file: None,
            debug_view: false,
        }
    }
}

pub fn ini_path(dir: &Path) -> PathBuf {
    dir.join("EldenRingContactShadow.ini")
}

fn parse_bool(value: &str) -> bool {
    matches!(
        value.to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

fn parse_ini(dir: &Path, cfg: &mut Config) {
    let Ok(text) = fs::read_to_string(ini_path(dir)) else {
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
        if let Some((k, v)) = line.split_once('=') {
            let key = k.trim().to_ascii_lowercase();
            let value = v.trim();
            match (section.as_str(), key.as_str()) {
                ("contactshadow" | "contact", "enabled") => cfg.enabled = parse_bool(value),
                ("contactshadow" | "contact", "logging" | "log") => cfg.logging = parse_bool(value),
                ("contactshadow" | "contact", "debugview" | "debug") => {
                    cfg.debug_view = parse_bool(value)
                }
                ("contactshadow" | "contact" | "compat", "twinsfile" | "table") => {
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
    pub fn load(dir: &Path) -> Self {
        let mut cfg = Self::default();
        cfg.log_path = dir.join("EldenRingContactShadow.log");
        parse_ini(dir, &mut cfg);
        cfg
    }

    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        let path = ini_path(dir);
        let existing = fs::read_to_string(&path).unwrap_or_default();
        let new_keys = format!(
            "Enabled={}\nLogging={}\nDebugView={}\nTwinsFile={}\n",
            self.enabled,
            self.logging,
            self.debug_view,
            self.twins_file.as_deref().unwrap_or("")
        );
        let out = rewrite_section(&existing, "ContactShadow", &new_keys, KEYS);
        fs::write(&path, out)
    }
}

/// 重写指定段：删除该段已知键（保留注释与其它键），在段首写入新键。
fn rewrite_section(existing: &str, section: &str, new_keys: &str, known: &[&str]) -> String {
    let mut out = String::new();
    let mut in_target = false;
    let mut inserted = false;
    let mut found = false;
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
                found = true;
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
    if !found {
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
    fn saves_and_parses() {
        let dir = std::env::temp_dir().join("ecs_cfg_test");
        let _ = fs::create_dir_all(&dir);
        let mut cfg = Config::default();
        cfg.enabled = false;
        cfg.logging = true;
        cfg.debug_view = true;
        cfg.save(&dir).unwrap();
        let mut parsed = Config::default();
        parse_ini(&dir, &mut parsed);
        assert!(!parsed.enabled);
        assert!(parsed.logging);
        assert!(parsed.debug_view);
        let text1 = fs::read_to_string(ini_path(&dir)).unwrap();
        cfg.save(&dir).unwrap();
        let text2 = fs::read_to_string(ini_path(&dir)).unwrap();
        assert_eq!(text1, text2);
        let _ = fs::remove_dir_all(&dir);
    }
}
