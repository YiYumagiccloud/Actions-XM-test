//! 配置持久化：记住主题、背景材质和上次使用的脚本。

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    /// true = 深色, false = 浅色
    pub dark: bool,
    /// auto / mica / acrylic / tabbed / aero / none
    pub backdrop: String,
    /// 上次加载的配置脚本路径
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

fn config_path() -> PathBuf {
    let base = dirs::config_dir().unwrap_or_else(|| PathBuf::from("."));
    base.join("金手指格式转换器").join("config.json")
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
