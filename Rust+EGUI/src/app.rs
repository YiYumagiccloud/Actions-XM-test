//! 主界面：egui + fluent-egui (WinUI 3 外观)，含主题/材质、Lua 配置管理与文本对比。

use std::path::{Path, PathBuf};
use std::time::Instant;

use eframe::egui;
use egui::RichText;
use fluent_egui::winui::{self, BackdropKind, FluentIcon, FluentTheme, ThemeConfig, icon_font_id};
use fluent_egui::winui::prelude::*;

use crate::config::{self, AppConfig};
use crate::differ::{self, DiffStats};
use crate::lua_engine::{LuaEngine, EXAMPLE_XML_TO_CODES, NEW_CONFIG_TEMPLATE};
use crate::ui_theme;

const SAMPLE_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<_S>
  <folder name="宝可梦 白金">
    <name>宝可梦 白金</name>
    <cheat>
      <name>无限金钱</name>
      <codes>94000130 fcff0000 62101d40 00000000</codes>
    </cheat>
    <cheat>
      <name>全部道具</name>
      <codes>d5000000 00000001 c0000000 0000000f</codes>
    </cheat>
  </folder>
</S>"#;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Convert,
    Diff,
    About,
}

#[derive(Clone, Copy)]
enum NoticeKind {
    Info,
    Warn,
    Error,
}

struct Notice {
    text: String,
    kind: NoticeKind,
    at: Instant,
}

pub struct ConverterApp {
    engine: LuaEngine,
    config: AppConfig,
    left: String,
    right: String,
    status: String,
    notice: Option<Notice>,
    tab: Tab,
    diff_lines: Vec<differ::DiffLine>,
    diff_stats: DiffStats,
    theme: FluentTheme,
    backdrop: BackdropKind,
    backdrop_applied: bool,
    config_file: Option<PathBuf>,
    editor_open: bool,
    editor_name: String,
    editor_code: String,
    first_frame: bool,
    font_patch_done: bool,
    tab_index: usize,
    settings_open: bool,
}

impl ConverterApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let config = AppConfig::load();
        let backdrop = parse_backdrop(&config.backdrop);
        let theme = if config.dark {
            FluentTheme::Dark
        } else {
            FluentTheme::Light
        };
        winui::install(&cc.egui_ctx, ThemeConfig::new(theme));
        // 注意：字体补丁不能在 new() 里做——install 的 set_fonts 要到下一帧才生效，
        // 此刻读回的会是旧定义（缺图标字体）。改到 ui() 首帧调用，见 font_patch_done。

        let mut engine = LuaEngine::new().expect("内置默认脚本应当可用");
        let mut config_file = None;
        if let Some(saved) = config.last_script.as_ref() {
            let path = config::resolve_script_path(saved);
            if path.is_file() {
                let info = engine.load_file(&path);
                if info.error.is_none() {
                    config_file = Some(path);
                }
            }
        }

        let mut app = Self {
            engine,
            config,
            left: SAMPLE_XML.to_string(),
            right: String::new(),
            status: "准备就绪：左边贴原文，点「开始转换」；也可点「选择配置」换转换规则。".to_string(),
            notice: None,
            tab: Tab::Convert,
            diff_lines: Vec::new(),
            diff_stats: DiffStats::default(),
            theme,
            backdrop,
            backdrop_applied: false,
            config_file,
            editor_open: false,
            editor_name: "我的配置.lua".to_string(),
            editor_code: NEW_CONFIG_TEMPLATE.to_string(),
            first_frame: true,
            font_patch_done: false,
            tab_index: 0,
            settings_open: false,
        };
        app.recompute_diff();
        app
    }

    fn notify(&mut self, text: impl Into<String>, kind: NoticeKind) {
        self.notice = Some(Notice {
            text: text.into(),
            kind,
            at: Instant::now(),
        });
    }

    fn set_theme(&mut self, ctx: &egui::Context, dark: bool) {
        self.theme = if dark {
            FluentTheme::Dark
        } else {
            FluentTheme::Light
        };
        self.config.dark = dark;
        self.config.save();
        winui::apply_theme(ctx, ThemeConfig::new(self.theme));
        self.backdrop_applied = false;
        self.status = if dark {
            "已切换到深色主题".to_string()
        } else {
            "已切换到浅色主题".to_string()
        };
    }

    fn set_backdrop(&mut self, kind: BackdropKind, label: &str) {
        self.backdrop = kind;
        self.config.backdrop = label.to_string();
        self.config.save();
        self.backdrop_applied = false;
        self.status = format!("背景材质已切换为 {label}（Windows 11 上为原生效果，其它平台自动降级）");
    }

    fn recompute_diff(&mut self) {
        let (lines, stats) = differ::compare(&self.left, &self.right);
        self.diff_lines = lines;
        self.diff_stats = stats;
    }

    // ---------- 动作 ----------

    fn do_convert(&mut self) {
        if self.left.trim().is_empty() {
            self.notify("左边文本框是空的，先贴点内容或打开 XML 文件。", NoticeKind::Warn);
            return;
        }
        let outcome = self.engine.convert(&self.left);
        match outcome.error {
            Some(err) => {
                self.right.clear();
                self.notify(format!("转换失败：{err}"), NoticeKind::Error);
                self.status = format!("转换失败：{err}");
            }
            None => {
                let lines = outcome.output.lines().count();
                self.right = outcome.output;
                self.notify(
                    format!("转换完成：{lines} 行，用时 {} ms", outcome.elapsed_ms),
                    NoticeKind::Info,
                );
                self.status = format!(
                    "配置「{}」转换完成：{lines} 行 · {} 字符 · {} ms",
                    self.engine.name,
                    self.right.chars().count(),
                    outcome.elapsed_ms
                );
            }
        }
        self.recompute_diff();
    }

    fn pick_config(&mut self) {
        let picked = rfd::FileDialog::new()
            .add_filter("Lua 配置", &["lua"])
            .set_directory(config::app_dir())
            .set_title("选择转换配置（Lua 脚本）")
            .pick_file();
        let Some(path) = picked else {
            self.status = "已取消选择配置".to_string();
            return;
        };
        let info = self.engine.load_file(&path);
        if let Some(err) = info.error {
            self.notify(format!("加载配置失败：{err}"), NoticeKind::Error);
            self.status = format!("加载配置失败：{err}");
            return;
        }
        self.config_file = Some(path.clone());
        self.config.last_script = Some(config::store_script_path(&path));
        self.config.save();
        self.editor_code = self.engine.source.clone();
        self.editor_name = path
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "配置.lua".to_string());
        if !info.warnings.is_empty() {
            self.notify(
                format!("安全警告：{}", info.warnings.join(" ")),
                NoticeKind::Warn,
            );
        } else {
            self.notify(format!("已加载配置：{}", info.name), NoticeKind::Info);
        }
        self.status = format!("当前配置：{}", info.name);
    }

    fn new_config(&mut self) {
        self.editor_name = "我的配置.lua".to_string();
        self.editor_code = NEW_CONFIG_TEMPLATE.to_string();
        self.editor_open = true;
        self.status = "已打开配置编辑器：模板里有两个函数，把 set_right 的内容换成你的逻辑即可。".to_string();
    }

    fn save_editor(&mut self) {
        let config_dir = config::config_dir();
        let _ = std::fs::create_dir_all(&config_dir);
        let path = rfd::FileDialog::new()
            .add_filter("Lua 配置", &["lua"])
            .set_directory(config_dir)
            .set_file_name(&self.editor_name)
            .set_title("保存配置脚本")
            .save_file();
        let Some(path) = path else { return };
        if let Err(err) = std::fs::write(&path, &self.editor_code) {
            self.notify(format!("保存失败：{err}"), NoticeKind::Error);
            return;
        }
        let name = path
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "配置.lua".to_string());
        let info = self.engine.load(&name, &self.editor_code);
        if let Some(err) = info.error {
            self.notify(format!("脚本有错误，已保存但未加载：{err}"), NoticeKind::Error);
            return;
        }
        self.config_file = Some(path.clone());
        self.config.last_script = Some(config::store_script_path(&path));
        self.config.save();
        self.editor_open = false;
        if !info.warnings.is_empty() {
            self.notify(format!("安全警告：{}", info.warnings.join(" ")), NoticeKind::Warn);
        } else {
            self.notify(format!("新配置「{name}」已保存并加载"), NoticeKind::Info);
        }
        self.status = format!("当前配置：{name}");
    }

    fn load_example(&mut self) {
        let info = self.engine.load("示例 · XML 提取 codes", EXAMPLE_XML_TO_CODES);
        if let Some(err) = info.error {
            self.notify(format!("示例脚本加载失败：{err}"), NoticeKind::Error);
            return;
        }
        self.notify("已加载示例配置：从 XML 中提取 <codes> 内容", NoticeKind::Info);
        self.status = "当前配置：示例 · XML 提取 codes".to_string();
    }

    fn open_xml(&mut self) {
        let picked = rfd::FileDialog::new()
            .add_filter("金手指 XML", &["xml"])
            .add_filter("文本文件", &["txt"])
            .set_title("打开金手指文件")
            .pick_file();
        let Some(path) = picked else { return };
        match read_text_file(&path) {
            Ok(text) => {
                let name = path
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default();
                self.left = text;
                self.right.clear();
                self.recompute_diff();
                self.status = format!("已打开 {name}，点「开始转换」继续");
                self.notify(format!("已打开 {name}"), NoticeKind::Info);
            }
            Err(err) => self.notify(format!("打开文件失败：{err}"), NoticeKind::Error),
        }
    }

    fn save_result(&mut self, ctx: &egui::Context) {
        if self.right.trim().is_empty() {
            self.notify("右边还没有内容，先转换一下。", NoticeKind::Warn);
            return;
        }
        let picked = rfd::FileDialog::new()
            .add_filter("文本文件", &["txt"])
            .set_file_name("转换结果.txt")
            .set_title("保存转换结果")
            .save_file();
        if let Some(path) = picked {
            match std::fs::write(&path, &self.right) {
                Ok(_) => {
                    self.status = format!("已保存到 {}", path.display());
                    self.notify("结果已保存", NoticeKind::Info);
                }
                Err(err) => self.notify(format!("保存失败：{err}"), NoticeKind::Error),
            }
        }
        let _ = ctx;
    }

    fn clear_all(&mut self) {
        self.left.clear();
        self.right.clear();
        self.recompute_diff();
        self.status = "已清空".to_string();
    }

    // ---------- 界面片段 ----------

    /// 用 LayoutJob 分别指定图标字体与中文正文字体，避免中文被图标字体渲染成方块。
    fn icon_text(ui: &egui::Ui, icon: FluentIcon, text: &str, size: f32) -> egui::text::LayoutJob {
        let mut job = egui::text::LayoutJob::default();
        let color = ui.visuals().text_color();
        job.append(
            &icon.glyph().to_string(),
            0.0,
            egui::TextFormat {
                font_id: icon_font_id(size),
                color,
                ..Default::default()
            },
        );
        job.append(
            &format!("  {text}"),
            0.0,
            egui::TextFormat {
                font_id: egui::FontId::proportional(13.5),
                color,
                ..Default::default()
            },
        );
        job
    }

    /// 带 Segoe Fluent 图标的自建按钮，比默认按钮更贴近 WinUI 3。
    fn fluent_btn(ui: &mut egui::Ui, icon: FluentIcon, label: &str) -> bool {
        let job = Self::icon_text(ui, icon, label, 15.0);
        let b = egui::Button::new(job)
            .min_size(egui::vec2(0.0, 30.0));
        ui.add(b).clicked()
    }

    fn ui_toolbar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;

            // 第一组：配置管理（用户要求放在「开始转换」之前）
            if Self::fluent_btn(ui, FluentIcon::Add, "新建配置") {
                self.new_config();
            }
            if Self::fluent_btn(ui, FluentIcon::Folder, "选择配置") {
                self.pick_config();
            }
            if Self::fluent_btn(ui, FluentIcon::Palette, "载入示例") {
                self.load_example();
            }

            ui.separator();

            // 第二组：核心操作
            ui.winui(|ui| {
                if ui.accent_button("开始转换").clicked() {
                    self.do_convert();
                }
            });
            if Self::fluent_btn(ui, FluentIcon::OpenFile, "打开 XML") {
                self.open_xml();
            }

            ui.separator();

            // 第三组：结果处理
            if Self::fluent_btn(ui, FluentIcon::Save, "保存结果") {
                self.save_result(ctx);
            }
            if Self::fluent_btn(ui, FluentIcon::Copy, "复制结果") {
                ctx.copy_text(self.right.clone());
                self.notify("已复制结果到剪贴板", NoticeKind::Info);
            }
            if Self::fluent_btn(ui, FluentIcon::Delete, "清空") {
                self.clear_all();
            }
        });
    }

    /// 右上角的设置浮层：收纳主题与背景材质，避免主界面按钮堆积。
    fn ui_settings_panel(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let dark = self.config.dark;
        ui.label(RichText::new("外观").strong().size(13.0));
        ui.horizontal(|ui| {
            let w = (ui.available_width() - 6.0) / 2.0;
            let light_btn = egui::Button::new(RichText::new("☀  浅色").size(13.0))
                .min_size(egui::vec2(w, 30.0))
                .selected(!dark);
            let dark_btn = egui::Button::new(RichText::new("🌙  深色").size(13.0))
                .min_size(egui::vec2(w, 30.0))
                .selected(dark);
            if ui.add(light_btn).clicked() && dark {
                self.set_theme(ctx, false);
            }
            if ui.add(dark_btn).clicked() && !dark {
                self.set_theme(ctx, true);
            }
        });

        ui.add_space(8.0);
        ui.label(RichText::new("窗口背景材质").strong().size(13.0));
        ui.label(
            RichText::new("云母 / 亚克力为 Windows 11 原生效果，其它平台自动降级。")
                .size(11.5)
                .weak(),
        );
        for (label, kind) in [
            ("自动", BackdropKind::Auto),
            ("云母 (Mica)", BackdropKind::Mica),
            ("亚克力 (Acrylic)", BackdropKind::Acrylic),
            ("选项卡 (Tabbed)", BackdropKind::Tabbed),
            ("关闭", BackdropKind::None),
        ] {
            let key = backdrop_key(kind);
            let selected = self.config.backdrop == key;
            if ui
                .selectable_label(selected, RichText::new(label).size(13.0))
                .clicked()
                && !selected
            {
                self.set_backdrop(kind, key);
            }
        }
    }

    fn ui_warnings(&self, ui: &mut egui::Ui) {
        if self.engine.warnings.is_empty() {
            return;
        }
        let color = ui.visuals().warn_fg_color;
        egui::Frame::new()
            .fill(ui.visuals().extreme_bg_color)
            .inner_margin(egui::Margin::symmetric(10, 8))
            .corner_radius(6.0)
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(color, "⚠ 安全警告");
                    ui.label(format!(
                        "当前配置包含非纯文本操作：{}。脚本已在沙箱内运行（禁用文件/系统接口，限制内存与指令数）。",
                        self.engine.warnings.join(" ")
                    ));
                });
            });
    }

    fn ui_convert(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        self.ui_toolbar(ui, ctx);
        ui.add_space(8.0);

        // 当前配置条：一行说明 + 契约提示
        egui::Frame::new()
            .fill(ui.visuals().widgets.inactive.weak_bg_fill)
            .corner_radius(6.0)
            .inner_margin(egui::Margin::symmetric(12, 7))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(Self::icon_text(ui, FluentIcon::Settings, &self.engine.name, 14.0));
                    ui.label(RichText::new("·").weak());
                    ui.label(RichText::new("当前配置").size(12.5).weak());
                    ui.label(RichText::new("·").weak());
                    ui.label(RichText::new("契约：get_left(input) → set_right(input)，改 .lua 无需重新编译").size(12.5).weak());
                });
            });

        self.ui_warnings(ui);
        ui.add_space(8.0);

        let available = ui.available_width();
        let gap = 12.0;
        let column = (available - gap) / 2.0;
        let editor_height = ui.available_height().max(180.0) - 4.0;

        ui.horizontal(|ui| {
            // 左：输入卡片
            ui.allocate_ui_with_layout(
                egui::vec2(column, ui.available_height()),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    self.editor_card(
                        ui,
                        "输入（原文）",
                        FluentIcon::OpenFile,
                        self.left.lines().count(),
                        column,
                        editor_height,
                        true,
                    );
                },
            );
            ui.add_space(gap);
            // 右：输出卡片
            ui.allocate_ui_with_layout(
                egui::vec2(column, ui.available_height()),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    self.editor_card(
                        ui,
                        "输出（结果）",
                        FluentIcon::Save,
                        self.right.lines().count(),
                        column,
                        editor_height,
                        false,
                    );
                },
            );
        });
    }

    /// 带标题栏与行数统计的代码编辑卡片。
    /// `writable` 决定编辑结果是否写回 self.left/self.right（见下方调用处说明）。
    fn editor_card(
        &mut self,
        ui: &mut egui::Ui,
        title: &str,
        icon: FluentIcon,
        lines: usize,
        width: f32,
        height: f32,
        is_left: bool,
    ) {
        egui::Frame::new()
            .fill(ui.visuals().widgets.inactive.weak_bg_fill)
            .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
            .corner_radius(8.0)
            .inner_margin(egui::Margin::symmetric(10, 10))
            .show(ui, |ui| {
                ui.set_width(width - 20.0);
                ui.horizontal(|ui| {
                    ui.label(Self::icon_text(ui, icon, title, 15.0));
                    ui.add_space(ui.available_width() - 60.0);
                    ui.label(RichText::new(format!("{lines} 行")).size(11.5).weak());
                });
                ui.add_space(4.0);
                let hint = if is_left {
                    "把 usrcheat.xml 原文贴在这里…"
                } else {
                    "转换结果会出现在这里…"
                };
                let target = if is_left {
                    &mut self.left
                } else {
                    &mut self.right
                };
                ui.add_sized(
                    [width - 20.0, height - 34.0],
                    egui::TextEdit::multiline(target)
                        .code_editor()
                        .hint_text(hint),
                );
            });
    }

    fn ui_diff(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.strong("文本对比");
            ui.label(format!(
                "相同 {} 行 · 新增 {} 行 · 删除 {} 行",
                self.diff_stats.same, self.diff_stats.added, self.diff_stats.removed
            ));
            if ui.button("刷新对比").clicked() {
                self.recompute_diff();
            }
        });
        ui.separator();
        if self.diff_lines.is_empty() {
            ui.label("还没有内容可对比：先在「转换」页产生输出，再来这里看差异。");
            return;
        }
        egui::ScrollArea::both()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for line in &self.diff_lines {
                    let (sign, color) = match line.tag {
                        similar::ChangeTag::Equal => ("  ", ui.visuals().weak_text_color()),
                        similar::ChangeTag::Delete => ("- ", ui.visuals().error_fg_color),
                        similar::ChangeTag::Insert => ("+ ", egui::Color32::from_rgb(80, 200, 140)),
                    };
                    ui.horizontal(|ui| {
                        ui.monospace(format!("{:>4}", line.old_no.map(|n| n.to_string()).unwrap_or_default()));
                        ui.monospace(format!("{:>4}", line.new_no.map(|n| n.to_string()).unwrap_or_default()));
                        ui.colored_label(color, format!("{sign}{}", line.text));
                    });
                }
            });
    }

    fn ui_about(&mut self, ui: &mut egui::Ui) {
        ui.strong("金手指格式转换器 v2.0.0");
        ui.label("Rust · egui + fluent-egui (WinUI 3 外观) · 内置 Lua 配置");
        ui.add_space(6.0);
        ui.label("配置脚本契约（两个函数，改 .lua 无需重新编译）：");
        ui.monospace("get_left(input) -> string   // 取左边文本框，可预处理");
        ui.monospace("set_right(input) -> string  // 转换逻辑，返回值进入右边文本框");
        ui.add_space(6.0);
        ui.label("安全：禁用 io/os/package/debug，限制内存 64 MiB 与指令数；静态扫描到可疑调用会在转换页给出警告。");
        ui.label("背景材质：云母 / 亚克力为 Windows 11 原生效果，其它平台自动降级为 Fluent 表面。");
        ui.label(format!(
            "便携版：配置写在软件旁边的「配置」文件夹（{}），不写 C 盘用户目录。",
            config::config_dir().display()
        ));
        ui.add_space(6.0);
        ui.label("快捷键：Ctrl+Enter 转换 · Ctrl+O 打开 · Ctrl+S 保存 · Ctrl+L 清空");
    }

    fn draw_notice(&mut self, ctx: &egui::Context) {
        let expired = self
            .notice
            .as_ref()
            .is_some_and(|n| n.at.elapsed().as_secs() > 6);
        if expired {
            self.notice = None;
        }
        let Some(notice) = &self.notice else { return };
        let style = ctx.style_of(ctx.theme());
        let (color, title) = match notice.kind {
            NoticeKind::Info => (egui::Color32::from_rgb(80, 200, 140), "提示"),
            NoticeKind::Warn => (style.visuals.warn_fg_color, "注意"),
            NoticeKind::Error => (style.visuals.error_fg_color, "错误"),
        };
        let text = notice.text.clone();
        egui::Window::new(title)
            .anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-24.0, -48.0))
            .collapsible(false)
            .resizable(false)
            .title_bar(false)
            .frame(
                egui::Frame::new()
                    .fill(style.visuals.window_fill)
                    .stroke(style.visuals.window_stroke)
                    .shadow(style.visuals.window_shadow)
                    .inner_margin(egui::Margin::symmetric(14, 10))
                    .corner_radius(8.0),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.colored_label(color, "●");
                    ui.label(&text);
                });
            });
    }

    fn draw_editor(&mut self, ctx: &egui::Context) {
        if !self.editor_open {
            return;
        }
        let mut open = self.editor_open;
        egui::Window::new("新建配置 · 编辑器")
            .open(&mut open)
            .default_size([900.0, 700.0])
            .resizable(true)
            .collapsible(false)
            .show(ctx, |ui| {
                ui.label("模板已写好两个函数：get_left 取左边文本，set_right 输出到右边。把中间逻辑换成你自己的即可。");
                ui.horizontal(|ui| {
                    ui.label("文件名");
                    ui.text_edit_singleline(&mut self.editor_name);
                });
                ui.add_space(4.0);
                egui::ScrollArea::vertical()
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut self.editor_code)
                                .code_editor()
                                .desired_rows(26)
                                .hint_text("-- 在这里写 Lua 脚本…"),
                        );
                    });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.winui(|ui| {
                        if ui.accent_button("保存并加载").clicked() {
                            self.save_editor();
                        }
                    });
                    if ui.button("取消").clicked() {
                        self.editor_open = false;
                    }
                    ui.label("安全提示：脚本运行在禁用文件/系统接口的沙箱中。");
                });
            });
        self.editor_open = open;
    }
}

impl eframe::App for ConverterApp {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        // 首帧补丁字体：此时 fluent-egui 在 new() 里 set_fonts 的定义已生效，
        // 读回的是含图标字体的完整定义，补进中文字体后不会破坏图标。
        if !self.font_patch_done {
            ui_theme::patch_fonts_for_chinese(ui.ctx());
            self.font_patch_done = true;
        }

        // Mica / Acrylic：只在首帧或切换后同步一次原生背景材质
        if !self.backdrop_applied {
            if let Some(window) = frame.winit_window() {
                let status = winui::sync_window_backdrop(window, self.theme, self.backdrop);
                self.backdrop_applied = true;
                if !matches!(status, fluent_egui::winui::BackdropStatus::Applied) {
                    self.status = format!(
                        "背景材质未应用（{status:?}）：当前平台不支持原生 Mica/Acrylic，已使用 Fluent 表面。"
                    );
                }
            }
        }
        self.first_frame = false;
        let ctx = ui.ctx().clone();

        ui.winui(|ui| {
            // ---- 标题栏：干净的大标题 + 副标题，右上角为设置入口 ----
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new("金手指格式转换器")
                            .size(24.0)
                            .strong(),
                    );
                    ui.label(
                        RichText::new("金手指 XML → CAT / CODE  ·  内置 Lua，可热切换规则")
                            .size(12.5)
                            .weak(),
                    );
                });
                ui.add_space(ui.available_width() - 90.0);
                // 主题快捷切换
                let icon = if self.config.dark {
                    FluentIcon::Moon
                } else {
                    FluentIcon::Sun
                };
                if ui
                    .add(
                        egui::Button::new(RichText::new(icon.glyph()).font(icon_font_id(18.0)))
                            .frame(false)
                            .min_size(egui::vec2(32.0, 32.0)),
                    )
                    .on_hover_text(if self.config.dark { "切换到浅色" } else { "切换到深色" })
                    .clicked()
                {
                    self.set_theme(&ctx, !self.config.dark);
                }
                // 设置菜单按钮
                if ui
                    .add(
                        egui::Button::new(RichText::new(FluentIcon::Settings.glyph()).font(icon_font_id(18.0)))
                            .frame(false)
                            .min_size(egui::vec2(32.0, 32.0))
                            .selected(self.settings_open),
                    )
                    .on_hover_text("外观设置")
                    .clicked()
                {
                    self.settings_open = !self.settings_open;
                }
            });

            // 设置浮层（可收起）
            if self.settings_open {
                ui.add_space(6.0);
                egui::Frame::new()
                    .fill(ui.visuals().widgets.inactive.weak_bg_fill)
                    .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                    .corner_radius(8.0)
                    .inner_margin(egui::Margin::symmetric(14, 10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        self.ui_settings_panel(ui, &ctx);
                    });
            }

            ui.add_space(10.0);

            // ---- WinUI 风格分段标签页 ----
            {
                let mut selected = self.tab_index;
                let response = ui.segmented(&mut selected, ["转换", "文本对比", "关于"]);
                if response.changed() {
                    self.tab_index = selected;
                    self.tab = match selected {
                        1 => Tab::Diff,
                        2 => Tab::About,
                        _ => Tab::Convert,
                    };
                    if self.tab == Tab::Diff {
                        self.recompute_diff();
                    }
                }
            }

            ui.add_space(12.0);

            match self.tab {
                Tab::Convert => self.ui_convert(ui, &ctx),
                Tab::Diff => self.ui_diff(ui),
                Tab::About => self.ui_about(ui),
            }

            ui.add_space(8.0);
            ui.separator();
            ui.horizontal(|ui| {
                ui.label(RichText::new(FluentIcon::Info.glyph()).font(icon_font_id(13.0)));
                ui.label(RichText::new(&self.status).size(12.0).weak());
            });
        });

        self.draw_notice(&ctx);
        self.draw_editor(&ctx);
    }
}

fn parse_backdrop(s: &str) -> BackdropKind {
    match s {
        "mica" => BackdropKind::Mica,
        "acrylic" => BackdropKind::Acrylic,
        "tabbed" => BackdropKind::Tabbed,
        "aero" => BackdropKind::Aero,
        "none" => BackdropKind::None,
        _ => BackdropKind::Auto,
    }
}

fn backdrop_key(kind: BackdropKind) -> &'static str {
    match kind {
        BackdropKind::Auto => "auto",
        BackdropKind::Mica => "mica",
        BackdropKind::Acrylic => "acrylic",
        BackdropKind::Tabbed => "tabbed",
        BackdropKind::Aero => "aero",
        BackdropKind::None => "none",
    }
}

/// 读取文本：UTF-8 优先，失败退回 GB18030（金手指 XML 常见编码）
fn read_text_file(path: &Path) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let (text, _, had_errors) = encoding_rs::UTF_8.decode(&bytes);
    if !had_errors {
        return Ok(text.into_owned());
    }
    let (text, _, _) = encoding_rs::GB18030.decode(&bytes);
    Ok(text.into_owned())
}
