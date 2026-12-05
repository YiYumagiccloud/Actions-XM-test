//! 主界面：egui + fluent-egui (WinUI 3 外观)，含主题/材质、Lua 配置管理与文本对比。

use std::path::{Path, PathBuf};
use std::time::Instant;

use eframe::egui;
use fluent_egui::winui::{self, BackdropKind, FluentTheme, ThemeConfig};
use fluent_egui::winui::prelude::*;

use crate::config::{self, AppConfig};
use crate::differ::{self, DiffStats};
use crate::lua_engine::{LuaEngine, EXAMPLE_XML_TO_CODES, NEW_CONFIG_TEMPLATE};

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

    fn ui_toolbar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.horizontal_wrapped(|ui| {
            // 用户要求：新建配置 / 选择配置 放在「开始转换」之前
            if ui.button("新建配置").clicked() {
                self.new_config();
            }
            if ui.button("选择配置").clicked() {
                self.pick_config();
            }
            if ui.button("载入示例").clicked() {
                self.load_example();
            }
            ui.separator();
            ui.winui(|ui| {
                if ui.accent_button("开始转换").clicked() {
                    self.do_convert();
                }
            });
            if ui.button("打开 XML").clicked() {
                self.open_xml();
            }
            if ui.button("保存结果").clicked() {
                self.save_result(ctx);
            }
            if ui.button("复制结果").clicked() {
                ctx.copy_text(self.right.clone());
                self.notify("已复制结果到剪贴板", NoticeKind::Info);
            }
            if ui.button("清空").clicked() {
                self.clear_all();
            }
        });
    }

    fn ui_theme_bar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.horizontal_wrapped(|ui| {
            ui.label("外观");
            if ui.button(if self.config.dark { "● 深色" } else { "○ 深色" }).clicked() {
                self.set_theme(ctx, true);
            }
            if ui.button(if self.config.dark { "○ 浅色" } else { "● 浅色" }).clicked() {
                self.set_theme(ctx, false);
            }
            ui.separator();
            ui.label("背景");
            for (label, kind) in [
                ("自动", BackdropKind::Auto),
                ("云母", BackdropKind::Mica),
                ("亚克力", BackdropKind::Acrylic),
                ("选项卡", BackdropKind::Tabbed),
                ("关闭", BackdropKind::None),
            ] {
                let key = backdrop_key(kind);
                if ui.button(if self.config.backdrop == key {
                    format!("● {label}")
                } else {
                    format!("○ {label}")
                }).clicked() {
                    self.set_backdrop(kind, key);
                }
            }
        });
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
        ui.add_space(4.0);
        ui.label(format!(
            "当前配置：{} · 契约：get_left(input) → set_right(input)，改 .lua 文件无需重新编译",
            self.engine.name
        ));
        self.ui_warnings(ui);
        ui.add_space(6.0);

        let available = ui.available_width();
        let column = (available - 10.0) / 2.0;
        ui.horizontal(|ui| {
            ui.allocate_ui_with_layout(
                egui::vec2(column, ui.available_height()),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.strong("输入（原文）");
                    ui.add_sized(
                        [column, ui.available_height() - 4.0],
                        egui::TextEdit::multiline(&mut self.left)
                            .code_editor()
                            .hint_text("把 usrcheat.xml 原文贴在这里…"),
                    );
                },
            );
            ui.add_space(10.0);
            ui.allocate_ui_with_layout(
                egui::vec2(column, ui.available_height()),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.strong("输出（结果）");
                    ui.add_sized(
                        [column, ui.available_height() - 4.0],
                        egui::TextEdit::multiline(&mut self.right)
                            .code_editor()
                            .hint_text("转换结果会出现在这里…"),
                    );
                },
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
            ui.page_header("金手指格式转换器", "Rust 重写版 · Fluent UI · Lua 可配置转换");
            self.ui_theme_bar(ui, &ctx);
            ui.separator();
            ui.horizontal(|ui| {
                for (tab, label) in [
                    (Tab::Convert, "转换"),
                    (Tab::Diff, "文本对比"),
                    (Tab::About, "关于"),
                ] {
                    if ui.button(if self.tab == tab {
                        format!("● {label}")
                    } else {
                        format!("○ {label}")
                    }).clicked() {
                        self.tab = tab;
                        if tab == Tab::Diff {
                            self.recompute_diff();
                        }
                    }
                }
            });
            ui.separator();
            match self.tab {
                Tab::Convert => self.ui_convert(ui, &ctx),
                Tab::Diff => self.ui_diff(ui),
                Tab::About => self.ui_about(ui),
            }
            ui.add_space(6.0);
            ui.separator();
            ui.label(&self.status);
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
