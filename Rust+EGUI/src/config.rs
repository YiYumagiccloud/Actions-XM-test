//! 便携版配置持久化：配置写在 exe 旁边的「配置」文件夹里，不碰 C 盘。
//!
//! - `配置/config.json` 记住主题、背景材质和上次使用的脚本
//! - 脚本路径优先存相对路径，整个软件文件夹拷走后依然能找到

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    /// true = 深色, false = 浅色
    pub dark: bool,
    /// auto / mica / acrylic / tabbed / aero / none
    pub backdrop: String,
    /// 上次加载的配置脚本路径（相对软件目录，或绝对路径）
    pub last_script: Option<String>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            dark: false,
            backdrop: "auto".to_string(),
            last_script: None,
        }
    }
}

/// 软件所在目录（exe 旁边）。拿不到 exe 路径时退回当前工作目录。
pub fn app_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
}

/// 软件旁边的「配置」文件夹
pub fn config_dir() -> PathBuf {
    app_dir().join("配置")
}

fn config_path() -> PathBuf {
    config_dir().join("config.json")
}

/// 存档时把脚本路径尽量写成相对软件目录的路径，方便整包搬迁
pub fn store_script_path(path: &Path) -> String {
    match path.strip_prefix(app_dir()) {
        Ok(rel) => rel.to_string_lossy().to_string(),
        Err(_) => path.to_string_lossy().to_string(),
    }
}

/// 读档时还原：相对路径按软件目录解析，绝对路径原样使用
pub fn resolve_script_path(saved: &str) -> PathBuf {
    let path = PathBuf::from(saved);
    if path.is_absolute() {
        path
    } else {
        app_dir().join(path)
    }
}

impl AppConfig {
    pub fn load() -> Self {
        let path = config_path();
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let path = config_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(path, json);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_file_lives_next_to_app() {
        let path = config_path();
        assert_eq!(path.file_name().unwrap(), "config.json");
        assert_eq!(path.parent().unwrap(), config_dir());
        assert_eq!(config_dir().parent().unwrap(), app_dir());
    }

    #[test]
    fn script_path_roundtrip_inside_app_dir() {
        let script = app_dir().join("scripts").join("我的配置.lua");
        let saved = store_script_path(&script);
        assert!(!Path::new(&saved).is_absolute());
        assert_eq!(resolve_script_path(&saved), script);
    }
}
