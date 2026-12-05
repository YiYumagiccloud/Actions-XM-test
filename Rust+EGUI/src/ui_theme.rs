//! 字体与主题底层修复。
//!
//! 背景：fluent-egui 的 `install_system_fonts` 只把中文字体（微软雅黑）
//! 加进了 `Proportional` 字体族，`Monospace` 里没有中文字形。
//! 代码编辑器（`.code_editor()`）用的是等宽字体，于是中文全部显示为方块。
//!
//! 这里在 `winui::install` 之后调用，读回它安装好的**完整**字体定义
//! （含 Fluent 图标字体），克隆一份，把中文字体补进 Monospace 等字体族，
//! 再写回。这样中文和图标都能正常显示，二者互不破坏。

use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui::{Context, FontData, FontDefinitions, FontFamily, FontTweak};

/// 在 fluent-egui 完成主题安装之后调用，修补等宽字体的中文覆盖。
pub fn patch_fonts_for_chinese(ctx: &Context) {
    // 读回 fluent-egui 已安装的完整字体定义（含其图标字体）。
    // 注意：install 内部调用过 set_fonts，所以这里读到的就是最终定义。
    let mut fonts: FontDefinitions = ctx.fonts(|f| f.definitions().clone());

    const CJK_FONT_KEY: &str = "__cjk_for_ui";

    // 若 fluent-egui 已加载微软雅黑，直接复用它，避免重复读取大文件。
    // （Windows 上 key 为 "Microsoft YaHei"）
    let mut reused_yahoo = false;
    if let Some(data) = fonts.font_data.get("Microsoft YaHei").cloned() {
        fonts
            .font_data
            .insert(CJK_FONT_KEY.to_string(), Arc::clone(&data));
        reused_yahoo = true;
    }

    if !reused_yahoo {
        // 否则从系统里找一份支持中文的字体。
        if let Some(bytes) = load_cjk_font_bytes() {
            fonts.font_data.insert(
                CJK_FONT_KEY.to_string(),
                Arc::new(FontData::from_owned(bytes).tweak(FontTweak {
                    y_offset: -0.4,
                    ..Default::default()
                })),
            );
        } else {
            // 平台上实在没有中文字体：不改动，至少不会比原来更糟。
            return;
        }
    }

    // 把中文字体补进所有常用字体族的末尾作为兜底。
    // 放在末尾（而非开头）可保留各字体族原有的拉丁/等宽字形与图标字体。
    for family in [
        FontFamily::Monospace,
        FontFamily::Proportional,
    ] {
        let list = fonts.families.entry(family).or_default();
        if !list.iter().any(|name| name == CJK_FONT_KEY) {
            list.push(CJK_FONT_KEY.to_string());
        }
    }

    ctx.set_fonts(fonts);
}

/// 按平台候选路径读取一份中文字体文件。
fn load_cjk_font_bytes() -> Option<Vec<u8>> {
    let mut candidates: Vec<PathBuf> = Vec::new();

    #[cfg(windows)]
    {
        if let Some(windir) = std::env::var_os("WINDIR") {
            let fonts = PathBuf::from(windir).join("Fonts");
            for name in ["msyh.ttc", "simhei.ttf", "simsun.ttc", "msyhbd.ttc"] {
                candidates.push(fonts.join(name));
            }
        }
        // 便携版：也尝试软件目录下的字体，方便用户自带。
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                for name in ["msyh.ttc", "simhei.ttf", "NotoSansSC-Regular.otf", "SourceHanSansSC-Regular.otf"] {
                    candidates.push(dir.join(name));
                }
            }
        }
    }

    #[cfg(target_os = "macos")]
    {
        for p in [
            "/System/Library/Fonts/PingFang.ttc",
            "/System/Library/Fonts/STHeiti Medium.ttc",
            "/System/Library/Fonts/Hiragino Sans GB.ttc",
        ] {
            candidates.push(PathBuf::from(p));
        }
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    {
        for p in [
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
            "/usr/share/fonts/truetype/arphic/uming.ttc",
            "/usr/share/fonts/opentype/noto/NotoSansSC-Regular.otf",
        ] {
            candidates.push(PathBuf::from(p));
        }
    }

    for path in candidates {
        if let Ok(bytes) = std::fs::read(&path) {
            if !bytes.is_empty() {
                return Some(bytes);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::FontDefinitions;

    /// 验证：中文被补进 Monospace 族，且不破坏已有的字体定义（如图标字体）。
    #[test]
    fn patch_adds_cjk_to_monospace_and_keeps_others() {
        let ctx = Context::default();

        // 模拟 fluent-egui 的字体状态：默认定义 + 一个假图标字体族。
        let mut fonts = FontDefinitions::default();
        fonts.families.insert(
            FontFamily::Name("fake_icons".into()),
            vec!["fake_icons".into()],
        );
        ctx.set_fonts(fonts);

        // 与真实运行时序一致：set_fonts 要跑一帧后才生效。
        let _ = ctx.run_ui(eframe::egui::RawInput::default(), |_ui| {});

        patch_fonts_for_chinese(&ctx);

        // 补丁本身也调用了 set_fonts，再跑一帧让其生效。
        let _ = ctx.run_ui(eframe::egui::RawInput::default(), |_ui| {});

        ctx.fonts(|f| {
            let defs = f.definitions();
            let mono = defs.families.get(&FontFamily::Monospace).unwrap();
            assert!(
                mono.iter().any(|n| n == "__cjk_for_ui"),
                "Monospace 族应包含补入的中文字体"
            );
            assert!(
                defs.families.contains_key(&FontFamily::Name("fake_icons".into())),
                "补丁不应移除已有的图标字体族"
            );
        });
    }
}
