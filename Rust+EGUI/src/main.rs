// 关键：在 Windows 的 release 构建中隐藏控制台窗口。
// 双击 exe 时不再自动弹出黑色终端（GUI 子系统）。
// 保留 debug 构建的控制台，方便 cargo run 时看日志。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod config;
mod differ;
mod lua_engine;
mod ui_theme;

use fluent_egui::winui::{self, FluentTheme, ThemeConfig};

fn main() -> eframe::Result {
    let saved = config::AppConfig::load();
    let theme = if saved.dark {
        FluentTheme::Dark
    } else {
        FluentTheme::Light
    };
    winui::run_native(
        "金手指格式转换器 v2.0.0",
        ThemeConfig::new(theme),
        |cc| app::ConverterApp::new(cc),
    )
}
