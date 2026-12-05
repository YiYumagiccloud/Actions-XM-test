mod app;
mod config;
mod differ;
mod lua_engine;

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
