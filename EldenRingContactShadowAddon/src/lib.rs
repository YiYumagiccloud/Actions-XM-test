//! ReShade 6 add-on（`EldenRingContactShadow.addon64`）：
//! 《艾尔登法环》屏幕空间接触阴影（直接光）。
//!
//! 通过 ReShade 官方 `addon_event::create_pipeline` 事件，将 8 个
//! `GXLightAcc_*` 光照累加像素着色器替换为注入接触阴影的版本：
//!   - 方向光：DDirLight1 / DDirLightShadowed1 / DDirLightShadowed1_Cloud
//!   - 单光源点光/聚光：DPointLight1 / DSpotLight1 / DSpotLightShadowed1 /
//!     SpotLightMask1 / SpotLightMaskShadowed1
//!
//! 接触阴影在光照累加 PS 内计算：从深度缓冲重建视空间位置，沿入射光方向
//! 做屏幕空间短距离步进，若光线被近处几何体遮挡则衰减该光源的直接光。
//! 不修改任何绑定/根签名，不代理 D3D12，不写系统 DLL。
//!
//! 与 `ERRE.addon64`（GTAO/RemoveGlossClamp）可同时使用：本插件基于
//! RemoveGlossClamp 的 29 个 gloss twin 再注入接触阴影，无论两个 addon 的
//! 加载顺序如何，最终都会得到带接触阴影的版本。

mod config;
mod contact;
mod imgui;
mod logger;
mod reshade;

use std::ffi::{c_void, CString};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use config::Config;
use contact::Twin;
use reshade::{PipelineSubobject, ShaderDesc, PIPELINE_SUBOBJECT_PIXEL_SHADER};

struct Stats {
    total_replaced: u32,
    hits: Vec<(String, u32)>,
}

impl Stats {
    fn record(&mut self, name: &str) {
        self.total_replaced += 1;
        if let Some(e) = self.hits.iter_mut().find(|e| e.0 == name) {
            e.1 += 1;
        } else {
            self.hits.push((name.to_string(), 1));
        }
    }
}

struct Runtime {
    enabled: AtomicBool,
    logging: AtomicBool,
    debug_view: AtomicBool,
    stats: Mutex<Stats>,
}

impl Runtime {
    fn from_config(cfg: &Config) -> Self {
        Self {
            enabled: AtomicBool::new(cfg.enabled),
            logging: AtomicBool::new(cfg.logging),
            debug_view: AtomicBool::new(cfg.debug_view),
            stats: Mutex::new(Stats {
                total_replaced: 0,
                hits: Vec::new(),
            }),
        }
    }
}

struct State {
    config: Config,
    dir: PathBuf,
    twins: Vec<Twin>,
    debug_twins: Vec<Twin>,
    runtime: Runtime,
}

static STATE: OnceLock<State> = OnceLock::new();
static ADDON_MODULE: OnceLock<usize> = OnceLock::new();
static OVERLAY_SEEN: AtomicBool = AtomicBool::new(false);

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

fn load_twins(cfg: &Config, dir: &std::path::Path) -> Vec<Twin> {
    if let Some(file) = cfg.twins_file.as_deref() {
        let path = dir.join(file);
        match std::fs::read(&path) {
            Ok(data) => {
                logger::log(&format!("[ECS] loading external table '{}'", file));
                let t = contact::parse_table(&data, file);
                if !t.is_empty() {
                    return t;
                }
            }
            Err(e) => logger::log(&format!("[ECS] cannot read '{}': {}", file, e)),
        }
    }
    contact::load()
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
    let twins = load_twins(&config, &dir);
    let debug_twins = contact::load_debug();
    let runtime = Runtime::from_config(&config);

    logger::log(&format!(
        "[ECS] init: enabled={} twins={} debug_twins={} debug_view={} logging={}",
        config.enabled,
        twins.len(),
        debug_twins.len(),
        config.debug_view,
        config.logging
    ));
    logger::log(&format!(
        "[ECS] ui: overlay_api={} imgui_export={} imgui_table={} ready={}",
        reshade::overlay_api_available(),
        imgui_func.is_some(),
        imgui::bound_version(),
        imgui_bound
    ));

    let _ = STATE.set(State {
        config,
        dir,
        twins,
        debug_twins,
        runtime,
    });
    reshade::register_event(
        addon,
        reshade::EVENT_CREATE_PIPELINE,
        on_create_pipeline as *mut c_void,
    );
    let named_ok = reshade::register_overlay_for_addon(
        addon,
        cz!("ContactShadow").as_ptr(),
        on_overlay as *mut c_void,
    );
    let settings_ok = reshade::register_overlay(std::ptr::null(), on_overlay as *mut c_void);
    logger::log(&format!(
        "[ECS] ui: named_overlay={} settings_overlay={} (按 Home 打开 ReShade 界面)",
        named_ok, settings_ok
    ));
    true
}

/// ReShade add-on 卸载入口：void AddonUninit(HMODULE addon, HMODULE reshade)。
#[no_mangle]
pub extern "system" fn AddonUninit(addon: *mut c_void, _reshade: *mut c_void) {
    reshade::unregister_overlay_for_addon(
        addon,
        cz!("ContactShadow").as_ptr(),
        on_overlay as *mut c_void,
    );
    reshade::unregister_overlay(std::ptr::null(), on_overlay as *mut c_void);
    reshade::unregister_event(
        addon,
        reshade::EVENT_CREATE_PIPELINE,
        on_create_pipeline as *mut c_void,
    );
    reshade::unregister_addon(addon);
    logger::log("[ECS] unloaded");
}

/// bool (device, layout, subobject_count, const subobjects*)
unsafe extern "system" fn on_create_pipeline(
    _device: *mut c_void,
    _layout: u64,
    subobject_count: u32,
    subobjects: *const PipelineSubobject,
) -> bool {
    let Some(state) = STATE.get() else {
        return false;
    };
    if !state.runtime.enabled.load(Ordering::Relaxed) {
        return false;
    }
    let debug = state.runtime.debug_view.load(Ordering::Relaxed);
    let twins = if debug { &state.debug_twins } else { &state.twins };
    if subobjects.is_null() || twins.is_empty() {
        return false;
    }
    for i in 0..subobject_count as usize {
        let obj = &*subobjects.add(i);
        if obj.ty != PIPELINE_SUBOBJECT_PIXEL_SHADER || obj.count < 1 || obj.data.is_null() {
            continue;
        }
        let desc = &mut *(obj.data as *mut ShaderDesc);
        if desc.code.is_null() || desc.code_size < 32 || desc.code_size > 8 * 1024 * 1024 {
            continue;
        }
        let ps = std::slice::from_raw_parts(desc.code, desc.code_size);
        if let Some(rep) = contact::find_replacement(ps, twins) {
            desc.code = rep.as_ptr();
            desc.code_size = rep.len();
            let name = contact::name_from_ildn(contact::dxbc_ildn(ps).as_deref(), "?");
            let first = {
                let mut st = state.runtime.stats.lock().unwrap();
                let first = st.total_replaced == 0;
                st.record(&name);
                first
            };
            if first {
                logger::log(&format!(
                    "[ECS] replaced PS {} ({} -> {} bytes) via create_pipeline{}",
                    name,
                    ps.len(),
                    rep.len(),
                    if debug { " [DEBUG VIEW]" } else { "" }
                ));
            }
            return true;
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
    if !OVERLAY_SEEN.swap(true, Ordering::Relaxed) {
        logger::log(&format!(
            "[ECS] overlay callback fired (imgui_table={}, ready={})",
            imgui::bound_version(),
            imgui::available()
        ));
    }
    if !imgui::available() {
        return;
    }
    let Some(state) = STATE.get() else {
        return;
    };

    imgui::text(cz!("ContactShadow 接触阴影"));
    imgui::separator();
    txt("为直接光照累加着色器注入屏幕空间接触阴影（仅方向光与单光源点光/聚光）。");
    txt("修改设置后，已创建的管线不会自动重建；请重载关卡（或切换画质）让改动生效。");
    imgui::spacing();

    let mut enabled = state.runtime.enabled.load(Ordering::Relaxed);
    if imgui::checkbox(cz!("启用接触阴影"), &mut enabled) {
        state.runtime.enabled.store(enabled, Ordering::Relaxed);
        save_state(state);
    }
    if imgui::is_item_hovered() {
        imgui::tooltip(cz!("关闭后恢复游戏原生（或 RemoveGlossClamp）光照，可用来对比效果"));
    }

    let mut logging = state.runtime.logging.load(Ordering::Relaxed);
    if imgui::checkbox(cz!("写入详细日志（EldenRingContactShadow.log）"), &mut logging) {
        state.runtime.logging.store(logging, Ordering::Relaxed);
        logger::set_enabled(logging);
        save_state(state);
    }

    let mut debug = state.runtime.debug_view.load(Ordering::Relaxed);
    if imgui::checkbox(cz!("调试视图（黑白诊断条码，需重载关卡）"), &mut debug) {
        state.runtime.debug_view.store(debug, Ordering::Relaxed);
        save_state(state);
    }
    if imgui::is_item_hovered() {
        imgui::tooltip(cz!("输出诊断条码：读回屏幕尺寸(W/H)、深度、ndc 映射误差；正常游玩请关闭"));
    }
    imgui::spacing();

    let (total, hits) = {
        let st = state.runtime.stats.lock().unwrap();
        (st.total_replaced, st.hits.clone())
    };
    txt(&format!("已替换管线像素着色器：{} 次", total));
    for (name, n) in hits.iter().take(8) {
        txt(&format!("  {} x{}", name, n));
    }
    imgui::spacing();
    txt(&format!("内嵌替换表：{} 个 GXLightAcc_* 着色器", state.twins.len()));
    if state.runtime.debug_view.load(Ordering::Relaxed) {
        txt("当前为调试视图：画面为黑白诊断条码");
    }
    txt("支持：DDirLight1 / DDirLightShadowed1 / _Cloud / DPointLight1 / DSpotLight1 等");
}

fn save_state(state: &State) {
    let mut cfg = state.config.clone();
    cfg.enabled = state.runtime.enabled.load(Ordering::Relaxed);
    cfg.logging = state.runtime.logging.load(Ordering::Relaxed);
    cfg.debug_view = state.runtime.debug_view.load(Ordering::Relaxed);
    if let Err(e) = cfg.save(&state.dir) {
        logger::log(&format!("[ECS] save config failed: {}", e));
    }
}
