//! ReShade 6 add-on（`EldenRingPOM.addon64`）：《艾尔登法环》固定材质 POM 插件。
//!
//! 只做一件事：通过 ReShade 官方 `addon_event::create_pipeline` 事件，
//! 将游戏原版的 G-buffer 像素着色器替换为内置的 3 档固定材质 POM 着色器
//! （由 FSS Mod 的 POM twin 改写而来，已内联参数并改用原版根签名绑定）。
//!
//! 不包含 FSS 的「POM 材质工作室」UI，不注入系统 DLL，不代理 D3D12。
//! 只保留极简的开关 / 档位面板与 `EldenRingPOM.ini` 配置。

mod config;
mod imgui;
mod logger;
mod reshade;
mod table;

use std::ffi::{c_void, CString};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use config::{Config, PROFILE_CONSERVATIVE, PROFILE_STRONG};
use reshade::{PipelineSubobject, ShaderDesc, PIPELINE_SUBOBJECT_PIXEL_SHADER};
use table::{MatchOutcome, PomEntry};

const TABLE_BIN: &[u8] = include_bytes!("../assets/er_pom_fixed.bin");
const PROFILE_COUNT: usize = 3;

struct RuntimeSettings {
    enabled: AtomicBool,
    profile: AtomicI32,
    exact_length: AtomicBool,
    match_by_length: AtomicBool,
    logging: AtomicBool,
}

#[derive(Default)]
struct Stats {
    total_replaced: u32,
    hits: Vec<(String, u32)>,
    unmatched: Vec<(String, u32)>,
}

impl Stats {
    fn record_replace(&mut self, name: &str) {
        self.total_replaced += 1;
        if let Some(e) = self.hits.iter_mut().find(|e| e.0 == name) {
            e.1 += 1;
        } else {
            self.hits.push((name.to_string(), 1));
        }
    }

    /// 返回是否是首次见到该未命中着色器（用于日志去重）。
    fn record_unmatched(&mut self, label: &str) -> bool {
        if let Some(e) = self.unmatched.iter_mut().find(|e| e.0 == label) {
            e.1 += 1;
            false
        } else if self.unmatched.len() < 64 {
            self.unmatched.push((label.to_string(), 1));
            true
        } else {
            false
        }
    }
}

struct Runtime {
    settings: RuntimeSettings,
    stats: Mutex<Stats>,
}

impl Runtime {
    fn from_config(cfg: &Config) -> Self {
        Self {
            settings: RuntimeSettings {
                enabled: AtomicBool::new(cfg.enabled),
                profile: AtomicI32::new(cfg.profile.clamp(PROFILE_CONSERVATIVE, PROFILE_STRONG)),
                exact_length: AtomicBool::new(cfg.exact_length),
                match_by_length: AtomicBool::new(cfg.match_by_length),
                logging: AtomicBool::new(cfg.logging),
            },
            stats: Mutex::new(Stats::default()),
        }
    }

    fn snapshot_config(&self, base: &Config) -> Config {
        let mut cfg = base.clone();
        cfg.enabled = self.settings.enabled.load(Ordering::Relaxed);
        cfg.profile = self.settings.profile.load(Ordering::Relaxed);
        cfg.exact_length = self.settings.exact_length.load(Ordering::Relaxed);
        cfg.match_by_length = self.settings.match_by_length.load(Ordering::Relaxed);
        cfg.logging = self.settings.logging.load(Ordering::Relaxed);
        cfg
    }

    fn save(&self, base: &Config, dir: &std::path::Path) -> std::io::Result<()> {
        self.snapshot_config(base).save(dir)
    }
}

struct State {
    config: Config,
    dir: PathBuf,
    entries: Vec<PomEntry>,
    runtime: Runtime,
}

static STATE: OnceLock<State> = OnceLock::new();
static ADDON_MODULE: OnceLock<usize> = OnceLock::new();
static SAVED_AT: AtomicU32 = AtomicU32::new(0);

#[cfg(target_os = "windows")]
fn module_dir(module: *mut c_void) -> PathBuf {
    let mut buf = [0u16; 512];
    let len = unsafe { kernel32::GetModuleFileNameW(module, buf.as_mut_ptr(), buf.len() as u32) }
        as usize;
    let path = String::from_utf16_lossy(&buf[..len.min(buf.len())]);
    PathBuf::from(path)
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."))
}

#[cfg(not(target_os = "windows"))]
fn module_dir(_module: *mut c_void) -> PathBuf {
    PathBuf::from(".")
}

#[cfg(target_os = "windows")]
mod kernel32 {
    use std::ffi::c_void;
    #[link(name = "kernel32")]
    extern "system" {
        pub fn GetModuleFileNameW(h_module: *mut c_void, lp_filename: *mut u16, n_size: u32) -> u32;
    }
}

fn load_entries(cfg: &Config, dir: &std::path::Path) -> Vec<PomEntry> {
    if let Some(file) = cfg.table_file.as_deref() {
        let path = dir.join(file);
        match std::fs::read(&path) {
            Ok(data) => {
                logger::log(&format!("[POM] loading external table '{}'", file));
                let entries = table::parse_table(&data, file);
                if !entries.is_empty() {
                    return entries;
                }
            }
            Err(e) => logger::log(&format!("[POM] cannot read '{}': {}", file, e)),
        }
    }
    table::parse_table(TABLE_BIN, "embedded er_pom_fixed.bin")
}

/// ReShade add-on 入口：bool AddonInit(HMODULE addon, HMODULE reshade)。
#[no_mangle]
pub extern "system" fn AddonInit(addon: *mut c_void, reshade: *mut c_void) -> bool {
    if !reshade::register_addon(addon, reshade) {
        return false;
    }
    let _ = ADDON_MODULE.set(addon as usize);
    let dir = module_dir(addon);
    let config = Config::load(&dir);
    logger::init(&config.log_path, config.logging, addon);
    let imgui_func = reshade::imgui_function_table();
    let imgui_bound = unsafe { imgui::bind(imgui_func) };
    let entries = load_entries(&config, &dir);
    let runtime = Runtime::from_config(&config);

    logger::log(&format!(
        "[POM] init: enabled={} profile={} entries={} ({} materials x {} profiles) exact_length={} match_by_length={} logging={}",
        config.enabled,
        config.profile,
        entries.len(),
        entries.len() / PROFILE_COUNT.max(1),
        PROFILE_COUNT,
        config.exact_length,
        config.match_by_length,
        config.logging
    ));
    logger::log(&format!(
        "[POM] ui: overlay_api={} imgui_export={} imgui_table={} ready={}",
        reshade::overlay_api_available(),
        imgui_func.is_some(),
        imgui::bound_version(),
        imgui_bound
    ));

    let _ = STATE.set(State {
        config,
        dir,
        entries,
        runtime,
    });
    reshade::register_event(
        addon,
        reshade::EVENT_CREATE_PIPELINE,
        on_create_pipeline as *mut c_void,
    );
    let named_ok = reshade::register_overlay_for_addon(
        addon,
        cz!("EldenRingPOM").as_ptr(),
        on_overlay as *mut c_void,
    );
    let settings_ok = reshade::register_overlay(std::ptr::null(), on_overlay as *mut c_void);
    logger::log(&format!(
        "[POM] ui: named_overlay={} settings_overlay={} (按 Home 打开 ReShade 界面)",
        named_ok, settings_ok
    ));
    true
}

/// ReShade add-on 卸载入口：void AddonUninit(HMODULE addon, HMODULE reshade)。
#[no_mangle]
pub extern "system" fn AddonUninit(addon: *mut c_void, _reshade: *mut c_void) {
    reshade::unregister_overlay_for_addon(
        addon,
        cz!("EldenRingPOM").as_ptr(),
        on_overlay as *mut c_void,
    );
    reshade::unregister_overlay(std::ptr::null(), on_overlay as *mut c_void);
    reshade::unregister_event(
        addon,
        reshade::EVENT_CREATE_PIPELINE,
        on_create_pipeline as *mut c_void,
    );
    reshade::unregister_addon(addon);
    logger::log("[POM] unloaded");
}

/// bool (api::device *device, api::pipeline_layout layout,
///       uint32_t subobject_count, const api::pipeline_subobject *subobjects)
unsafe extern "system" fn on_create_pipeline(
    _device: *mut c_void,
    _layout: u64,
    subobject_count: u32,
    subobjects: *const PipelineSubobject,
) -> bool {
    let Some(state) = STATE.get() else {
        return false;
    };
    let s = &state.runtime.settings;
    if !s.enabled.load(Ordering::Relaxed) {
        return false;
    }
    replace_ps(
        subobject_count,
        subobjects,
        &state.entries,
        &state.runtime,
        s.profile.load(Ordering::Relaxed) as u16,
        s.exact_length.load(Ordering::Relaxed),
        s.match_by_length.load(Ordering::Relaxed),
    )
}

/// 遍历管线子对象，命中则替换像素着色器字节码并返回 true。
unsafe fn replace_ps(
    subobject_count: u32,
    subobjects: *const PipelineSubobject,
    entries: &[PomEntry],
    runtime: &Runtime,
    profile: u16,
    exact_length: bool,
    match_by_length: bool,
) -> bool {
    if subobjects.is_null() || entries.is_empty() {
        return false;
    }
    for i in 0..subobject_count as usize {
        let obj = &*subobjects.add(i);
        if obj.ty != PIPELINE_SUBOBJECT_PIXEL_SHADER || obj.count < 1 || obj.data.is_null() {
            continue;
        }
        // `data` 指向栈上的 api::shader_desc。
        let desc = &mut *(obj.data as *mut ShaderDesc);
        if desc.code.is_null() || desc.code_size < 32 || desc.code_size > 4 * 1024 * 1024 {
            continue;
        }
        let ps = std::slice::from_raw_parts(desc.code, desc.code_size);
        match table::find_match(ps, entries, profile, exact_length, match_by_length) {
            MatchOutcome::Replace(idx) => {
                let entry = &entries[idx];
                desc.code = entry.replacement.as_ptr();
                desc.code_size = entry.replacement.len();
                runtime
                    .stats
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .record_replace(&entry.name);
                logger::log(&format!(
                    "[POM] replaced PS '{}' ({} -> {} bytes, profile={}) via create_pipeline",
                    entry.name,
                    ps.len(),
                    entry.replacement.len(),
                    entry.profile
                ));
                return true;
            }
            MatchOutcome::AlreadyReplaced => {}
            MatchOutcome::NotMatched => {
                if logger::enabled() {
                    if let Some(name) = table::dxbc_ildn_name(ps) {
                        if name.contains("_Gbuf") {
                            let label = format!("{} ({}B)", name, ps.len());
                            let first = runtime
                                .stats
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .record_unmatched(&label);
                            if first {
                                logger::debug(&format!("[POM] no match: {}", label));
                            }
                        }
                    }
                }
            }
        }
    }
    false
}

fn txt(s: &str) {
    if let Ok(c) = CString::new(s) {
        imgui::text(&c);
    }
}

/// ReShade 设置页回调：void (api::effect_runtime *runtime)。
unsafe extern "system" fn on_overlay(_runtime: *mut c_void) {
    if !imgui::available() {
        return;
    }
    let Some(state) = STATE.get() else {
        return;
    };
    let s = &state.runtime.settings;

    imgui::text(cz!("Elden Ring 固定材质 POM"));
    imgui::separator();
    txt("仅替换内置固定材质 profile 的 G-buffer 着色器；修改档位后需重载关卡或切换画质生效。");
    imgui::spacing();

    let mut enabled = s.enabled.load(Ordering::Relaxed);
    if imgui::checkbox(cz!("启用 POM 替换"), &mut enabled) {
        s.enabled.store(enabled, Ordering::Relaxed);
    }
    if imgui::is_item_hovered() {
        imgui::tooltip(cz!("关闭后恢复游戏原生 G-buffer，可用来对比视差效果与帧率"));
    }

    let mut profile = s.profile.load(Ordering::Relaxed);
    let items = [
        cz!("浅浮雕 / 砖石（深度 0.0074）"),
        cz!("标准 / 岩石地面（深度 0.0149）"),
        cz!("强烈 / 洞穴粗石（深度 0.0350）"),
    ];
    if imgui::combo(cz!("材质档位"), &mut profile, &items) {
        s.profile
            .store(profile.clamp(PROFILE_CONSERVATIVE, PROFILE_STRONG), Ordering::Relaxed);
    }
    if imgui::is_item_hovered() {
        imgui::tooltip(cz!("档位越强视差位移越大；过强可能在掠射角出现拉伸，建议逐档测试"));
    }
    let cur = s.profile.load(Ordering::Relaxed) as u16;
    txt(&format!(
        "当前档位：{}；内置替换表 {} 条（24 个材质 × 3 档）",
        table::profile_label(cur),
        state.entries.len()
    ));
    imgui::spacing();

    let mut logging = s.logging.load(Ordering::Relaxed);
    if imgui::checkbox(cz!("写入详细日志（EldenRingPOM.log）"), &mut logging) {
        s.logging.store(logging, Ordering::Relaxed);
        logger::set_enabled(logging);
    }
    imgui::same_line();
    if imgui::button(cz!("保存设置")) {
        match state.runtime.save(&state.config, &state.dir) {
            Ok(()) => {
                SAVED_AT.store(1, Ordering::Relaxed);
                logger::log("[POM] 设置已保存到 EldenRingPOM.ini");
            }
            Err(e) => logger::log(&format!("[POM] 保存 EldenRingPOM.ini 失败: {}", e)),
        }
    }
    if SAVED_AT.swap(0, Ordering::Relaxed) != 0 {
        imgui::same_line();
        imgui::text(cz!("已保存"));
    }

    if imgui::collapsing_header(cz!("本次运行统计")) {
        let stats = state
            .runtime
            .stats
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        txt(&format!("已替换像素着色器 {} 次", stats.total_replaced));
        if stats.hits.is_empty() {
            txt("尚未命中任何内置材质；进入对应场景后会自动统计。");
        }
        for (name, count) in stats.hits.iter().take(12) {
            txt(&format!("  {}：{} 次", name, count));
        }
        if !stats.unmatched.is_empty() && logger::enabled() {
            imgui::spacing();
            txt("未命中的 G-buffer 着色器（前 8 个）：");
            for (name, count) in stats.unmatched.iter().take(8) {
                txt(&format!("  {} ×{}", name, count));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::PROFILE_STANDARD;

    fn embedded() -> Vec<PomEntry> {
        table::parse_table(TABLE_BIN, "embedded")
    }

    fn fake_dxbc(name: &str, total_len: usize) -> Vec<u8> {
        let mut out = vec![0u8; total_len.max(32)];
        out[0..4].copy_from_slice(b"DXBC");
        let path = format!(
            "N:\\GR\\data\\INTERROOT_win64\\shader\\sat\\rasterize\\{}\\Shader\\{}.ppo.pdb",
            name, name
        );
        let mut body = vec![0u8; 4];
        body[2..4].copy_from_slice(&(path.len() as u16).to_le_bytes());
        body.extend_from_slice(path.as_bytes());
        body.push(0);
        while body.len() % 4 != 0 {
            body.push(0);
        }
        let chunk_off = 36usize;
        out[28..32].copy_from_slice(&1u32.to_le_bytes());
        out[32..36].copy_from_slice(&(chunk_off as u32).to_le_bytes());
        out[chunk_off..chunk_off + 4].copy_from_slice(b"ILDN");
        out[chunk_off + 4..chunk_off + 8].copy_from_slice(&(body.len() as u32).to_le_bytes());
        out[chunk_off + 8..chunk_off + 8 + body.len()].copy_from_slice(&body);
        out
    }

    fn subobjects_for(desc: &mut ShaderDesc) -> [PipelineSubobject; 1] {
        [PipelineSubobject {
            ty: PIPELINE_SUBOBJECT_PIXEL_SHADER,
            count: 1,
            data: desc as *mut ShaderDesc as *mut c_void,
        }]
    }

    #[test]
    fn replaces_matching_pixel_shader_only() {
        let cfg = Config::default();
        let entries = embedded();
        let runtime = Runtime::from_config(&cfg);
        let target = entries
            .iter()
            .find(|e| e.profile == PROFILE_STANDARD as u16 && e.name == "M[Cave_Ore_001]_Gbuf")
            .unwrap();
        let fake = fake_dxbc(&target.name, target.original_len as usize);

        let mut ps_desc = ShaderDesc {
            code: fake.as_ptr(),
            code_size: fake.len(),
            entry_point: std::ptr::null(),
            spec_constants: 0,
            spec_constant_ids: std::ptr::null(),
            spec_constant_values: std::ptr::null(),
        };
        let subs = subobjects_for(&mut ps_desc);
        assert!(unsafe {
            replace_ps(
                subs.len() as u32,
                subs.as_ptr(),
                &entries,
                &runtime,
                PROFILE_STANDARD as u16,
                true,
                true,
            )
        });
        assert_eq!(ps_desc.code_size, target.replacement.len());
        assert_eq!(ps_desc.code, target.replacement.as_ptr());
        assert_eq!(runtime.stats.lock().unwrap().total_replaced, 1);

        // 非像素着色器子对象不会被触碰。
        let mut other_desc = ShaderDesc {
            code: fake.as_ptr(),
            code_size: fake.len(),
            entry_point: std::ptr::null(),
            spec_constants: 0,
            spec_constant_ids: std::ptr::null(),
            spec_constant_values: std::ptr::null(),
        };
        let mut other_subs = subobjects_for(&mut other_desc);
        other_subs[0].ty = 0;
        assert!(!unsafe {
            replace_ps(
                other_subs.len() as u32,
                other_subs.as_ptr(),
                &entries,
                &runtime,
                PROFILE_STANDARD as u16,
                true,
                true,
            )
        });
        assert_eq!(other_desc.code_size, fake.len());
    }
}
