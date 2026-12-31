//! ReShade 6 add-on (ERRE.addon64)：《艾尔登法环》渲染增强面板。
//!
//! 通过 ReShade 官方事件实现三项功能（不写系统 DLL、不代理 D3D12）：
//!   1. GTAO 替换（4 个 ScreenSpaceAO2 变体，带画质档位过滤）；
//!   2. RemoveGlossClamp（替换 29 个 GXLightAcc_* 光照累加 PS）；
//!   3. ShadowDepth32 / 深度偏置缩放 / 阴影剔除模式（阴影增强，实验性）。
//!
//! UI 参考 RenoDX：注册独立命名窗口（ReShadeRegisterOverlay），
//! 同时保留插件页设置区；ImGui 函数表按 ReShade 版本自动选择。

mod config;
mod gloss;
mod imgui;
mod logger;
mod reshade;
mod settings;
mod shadow;
mod twins;
mod xegtao;

use std::ffi::{c_void, CString};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::OnceLock;

use config::{Config, PROFILE_ALL, PROFILE_CUSTOM, PROFILE_HIGH_ONLY};
use reshade::{PipelineSubobject, ShaderDesc, PIPELINE_SUBOBJECT_PIXEL_SHADER};
use settings::Runtime;
use twins::{MatchFilter, Twin};

struct State {
    config: Config,
    dir: PathBuf,
    twins: Vec<Twin>,
    xegtao: Vec<Twin>,
    gloss: Vec<Twin>,
    runtime: Runtime,
}

static STATE: OnceLock<State> = OnceLock::new();
static ADDON_MODULE: OnceLock<usize> = OnceLock::new();
static SAVED_AT: AtomicU32 = AtomicU32::new(0);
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
    let twins = twins::load_twins(&config, &dir);
    let xegtao = twins::load_xegtao();
    let gloss = gloss::load();
    let runtime = Runtime::from_config(&config);
    xegtao::set_replacement_blobs(&xegtao);

    logger::log(&format!(
        "[ERRE] init: enabled={} exact_twin_length={} min_vanilla_bytes={} variant_mask=0x{:02x} variants={} xegtao={} gloss={} remove_gloss_clamp={} shadow32={} bias_scale={:.2} cull={} ao_backend={} ao=(str={:.2} rad={:.2} fall={:.2} pow={:.2}) dump_ao={}",
        config.enabled,
        config.exact_twin_length,
        config.min_vanilla_bytes,
        config.variant_mask,
        twins.len(),
        xegtao.len(),
        gloss.len(),
        config.remove_gloss_clamp,
        config.shadow_depth32,
        config.shadow_depth_bias_scale,
        config.shadow_caster_cull,
        if config.ao_backend == 1 { "FSS" } else { "XeGTAO" },
        config.ao_strength,
        config.ao_radius,
        config.ao_falloff,
        config.ao_power,
        config.dump_ao_shaders,
    ));
    if config.dump_ao_shaders {
        logger::log(&format!(
            "[ERRE] dump: original AO shaders -> {} (ERRE_AO_*.dxbc)",
            logger::addon_dir()
                .map(|d| d.display().to_string())
                .unwrap_or_else(|| "?".to_string())
        ));
    } else {
        logger::log("[ERRE] dump: original AO shaders disabled (DumpAOShaders=1 可开启)");
    }
    logger::log(&format!(
        "[ERRE] ui: overlay_api={} imgui_export={} imgui_table={} ready={}",
        reshade::overlay_api_available(),
        imgui_func.is_some(),
        imgui::bound_version(),
        imgui_bound
    ));

    let _ = STATE.set(State {
        config,
        dir,
        twins,
        xegtao,
        gloss,
        runtime,
    });
    reshade::register_event(
        addon,
        reshade::EVENT_CREATE_PIPELINE,
        on_create_pipeline as *mut c_void,
    );
    reshade::register_event(
        addon,
        shadow::EVENT_CREATE_RESOURCE,
        on_create_resource as *mut c_void,
    );
    reshade::register_event(
        addon,
        shadow::EVENT_INIT_RESOURCE,
        on_init_resource as *mut c_void,
    );
    reshade::register_event(
        addon,
        shadow::EVENT_DESTROY_RESOURCE,
        on_destroy_resource as *mut c_void,
    );
    reshade::register_event(
        addon,
        shadow::EVENT_CREATE_RESOURCE_VIEW,
        on_create_resource_view as *mut c_void,
    );
    reshade::register_event(
        addon,
        xegtao::EVENT_INIT_PIPELINE,
        xegtao::on_init_pipeline as *mut c_void,
    );
    reshade::register_event(
        addon,
        xegtao::EVENT_BIND_PIPELINE,
        xegtao::on_bind_pipeline as *mut c_void,
    );
    reshade::register_event(
        addon,
        xegtao::EVENT_PUSH_DESCRIPTORS,
        xegtao::on_push_descriptors as *mut c_void,
    );
    reshade::register_event(
        addon,
        xegtao::EVENT_PUSH_CONSTANTS,
        xegtao::on_push_constants as *mut c_void,
    );
    reshade::register_event(
        addon,
        xegtao::EVENT_BIND_DESCRIPTOR_TABLES,
        xegtao::on_bind_descriptor_tables as *mut c_void,
    );
    reshade::register_event(
        addon,
        xegtao::EVENT_EXECUTE_COMMAND_LIST,
        xegtao::on_execute_command_list as *mut c_void,
    );
    reshade::register_event(
        addon,
        xegtao::EVENT_MAP_BUFFER_REGION,
        xegtao::on_map_buffer_region as *mut c_void,
    );
    reshade::register_event(
        addon,
        xegtao::EVENT_UNMAP_BUFFER_REGION,
        xegtao::on_unmap_buffer_region as *mut c_void,
    );
    // 参考 RenoDX：注册独立命名窗口，按 Home 打开 ReShade 后直接可见；
    // 同时保留 title = null，使「插件」页本插件条目下也有同一套设置。
    let named_ok = reshade::register_overlay_for_addon(
        addon,
        cz!("ERRE").as_ptr(),
        on_overlay as *mut c_void,
    );
    let settings_ok = reshade::register_overlay(std::ptr::null(), on_overlay as *mut c_void);
    logger::log(&format!(
        "[ERRE] ui: named_overlay={} settings_overlay={} (按 Home 打开 ReShade 界面)",
        named_ok, settings_ok
    ));
    true
}

/// ReShade add-on 卸载入口：void AddonUninit(HMODULE addon, HMODULE reshade)。
#[no_mangle]
pub extern "system" fn AddonUninit(addon: *mut c_void, _reshade: *mut c_void) {
    reshade::unregister_overlay_for_addon(
        addon,
        cz!("ERRE").as_ptr(),
        on_overlay as *mut c_void,
    );
    reshade::unregister_overlay(std::ptr::null(), on_overlay as *mut c_void);
    for (event, cb) in [
        (reshade::EVENT_CREATE_PIPELINE, on_create_pipeline as *mut c_void),
        (shadow::EVENT_CREATE_RESOURCE, on_create_resource as *mut c_void),
        (shadow::EVENT_INIT_RESOURCE, on_init_resource as *mut c_void),
        (shadow::EVENT_DESTROY_RESOURCE, on_destroy_resource as *mut c_void),
        (
            shadow::EVENT_CREATE_RESOURCE_VIEW,
            on_create_resource_view as *mut c_void,
        ),
        (xegtao::EVENT_INIT_PIPELINE, xegtao::on_init_pipeline as *mut c_void),
        (xegtao::EVENT_BIND_PIPELINE, xegtao::on_bind_pipeline as *mut c_void),
        (
            xegtao::EVENT_PUSH_DESCRIPTORS,
            xegtao::on_push_descriptors as *mut c_void,
        ),
        (
            xegtao::EVENT_PUSH_CONSTANTS,
            xegtao::on_push_constants as *mut c_void,
        ),
        (
            xegtao::EVENT_BIND_DESCRIPTOR_TABLES,
            xegtao::on_bind_descriptor_tables as *mut c_void,
        ),
        (
            xegtao::EVENT_EXECUTE_COMMAND_LIST,
            xegtao::on_execute_command_list as *mut c_void,
        ),
        (
            xegtao::EVENT_MAP_BUFFER_REGION,
            xegtao::on_map_buffer_region as *mut c_void,
        ),
        (
            xegtao::EVENT_UNMAP_BUFFER_REGION,
            xegtao::on_unmap_buffer_region as *mut c_void,
        ),
    ] {
        reshade::unregister_event(addon, event, cb);
    }
    reshade::unregister_addon(addon);
    logger::log("[ERRE] unloaded");
}

/// bool (device, desc&, initial_data, initial_state)
unsafe extern "system" fn on_create_resource(
    _device: *mut c_void,
    desc: *mut shadow::ResourceDesc,
    _initial_data: *mut c_void,
    _initial_state: u32,
) -> bool {
    shadow::on_create_resource(desc)
}

/// void (device, const desc&, initial_data, initial_state, resource)
unsafe extern "system" fn on_init_resource(
    _device: *mut c_void,
    desc: *const shadow::ResourceDesc,
    _initial_data: *mut c_void,
    _initial_state: u32,
    resource: u64,
) {
    shadow::on_init_resource(desc, resource);
}

/// void (device, resource)
unsafe extern "system" fn on_destroy_resource(_device: *mut c_void, resource: u64) {
    shadow::on_destroy_resource(resource);
}

/// bool (device, resource, usage_type, resource_view_desc&)
unsafe extern "system" fn on_create_resource_view(
    _device: *mut c_void,
    resource: u64,
    usage: u32,
    desc: *mut shadow::ResourceViewDesc,
) -> bool {
    shadow::on_create_resource_view(resource, usage, desc)
}

/// bool (api::device *device, api::pipeline_layout layout,
///       uint32_t subobject_count, const api::pipeline_subobject *subobjects)
/// 把游戏原始的 AO 像素着色器（替换前）一次性导出到插件目录。
/// 仅匹配 `ScreenSpaceAO2*` / `GXLightDeferredAO*`，不受 GTAO/Gloss 开关与 Logging 影响。
unsafe fn dump_original_ao_shaders(subobject_count: u32, subobjects: *const PipelineSubobject) {
    if subobjects.is_null() {
        return;
    }
    for i in 0..subobject_count as usize {
        let obj = &*subobjects.add(i);
        if obj.ty != PIPELINE_SUBOBJECT_PIXEL_SHADER || obj.count < 1 || obj.data.is_null() {
            continue;
        }
        let desc = &*(obj.data as *const ShaderDesc);
        if desc.code.is_null() || desc.code_size < 32 || desc.code_size > 4 * 1024 * 1024 {
            continue;
        }
        let ps = std::slice::from_raw_parts(desc.code, desc.code_size);
        let Some((ildn, _, _)) = twins::dxbc_info(ps) else { continue };
        let name = twins::name_from_ildn(ildn.as_deref(), "");
        if name.starts_with("ScreenSpaceAO2") || name.starts_with("GXLightDeferredAO") {
            logger::dump_shader(&name, ps);
        }
    }
}

unsafe extern "system" fn on_create_pipeline(
    _device: *mut c_void,
    _layout: u64,
    subobject_count: u32,
    subobjects: *const PipelineSubobject,
) -> bool {
    // 先转储原版 AO（此时 desc.code 仍是游戏原始字节码，尚未被替换）。
    if let Some(st) = STATE.get() {
        if st.config.dump_ao_shaders {
            dump_original_ao_shaders(subobject_count, subobjects);
        }
    }

    // 阴影增强不依赖 GTAO 总开关。
    let mut modified = shadow::on_create_pipeline(subobject_count, subobjects);

    let Some(state) = STATE.get() else {
        return modified;
    };
    let s = &state.runtime.settings;
    let filter = MatchFilter {
        exact_twin_length: s.exact_twin_length.load(Ordering::Relaxed),
        min_vanilla_bytes: s.min_vanilla_bytes.load(Ordering::Relaxed),
        variant_mask: s.variant_mask.load(Ordering::Relaxed),
        length_tolerance: 32,
    };
    let ao_table: &[Twin] = if s.ao_backend.load(Ordering::Relaxed) == 1 {
        &state.twins
    } else {
        &state.xegtao
    };
    if replace_ps(
        subobject_count,
        subobjects,
        &state.config,
        ao_table,
        &state.gloss,
        filter,
        s.enabled.load(Ordering::Relaxed),
        s.gloss.load(Ordering::Relaxed),
        &state.runtime,
    ) {
        modified = true;
    }
    modified
}

/// 尝试替换像素着色器：先匹配高光截断表，再匹配 GTAO 表。
/// 返回是否替换了 PS；同时计入命中/跳过统计。
#[allow(clippy::too_many_arguments)]
unsafe fn replace_ps(
    subobject_count: u32,
    subobjects: *const PipelineSubobject,
    cfg: &Config,
    gtao: &[Twin],
    gloss_twins: &[Twin],
    filter: MatchFilter,
    gtao_enabled: bool,
    gloss_enabled: bool,
    runtime: &Runtime,
) -> bool {
    if subobjects.is_null() {
        return false;
    }
    if (!gtao_enabled || gtao.is_empty()) && (!gloss_enabled || gloss_twins.is_empty()) {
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

        if gloss_enabled && !gloss_twins.is_empty() {
            if let Some(replacement) = gloss::find_replacement(ps, gloss_twins) {
                desc.code = replacement.as_ptr();
                desc.code_size = replacement.len();
                runtime.record_gloss_hit();
                logger::log(&format!(
                    "[ERRE] replaced gloss PS ({} -> {} bytes) via create_pipeline",
                    ps.len(),
                    replacement.len()
                ));
                return true;
            }
        }

        if !gtao_enabled || gtao.is_empty() {
            continue;
        }
        match twins::find_replacement_filtered(ps, gtao, cfg, filter) {
            twins::MatchOutcome::Replace(replacement, idx) => {
                desc.code = replacement.as_ptr();
                desc.code_size = replacement.len();
                let label = gtao.get(idx).map(|t| t.name.as_str());
                runtime.record_hit(ps.len() as u32, true, label);
                logger::log(&format!(
                    "[ERRE] replaced PS ({} -> {} bytes, variant={}) via create_pipeline",
                    ps.len(),
                    replacement.len(),
                    label.unwrap_or("?")
                ));
                return true;
            }
            twins::MatchOutcome::Filtered => {
                runtime.record_hit(ps.len() as u32, false, None);
            }
            twins::MatchOutcome::NotAo => {}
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
            "[ERRE] overlay callback fired (imgui_table={}, ready={})",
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
    let s = &state.runtime.settings;

    imgui::text(cz!("ERRE 渲染增强"));
    imgui::separator();
    txt("XeGTAO 参数滑块实时生效；其余设置修改后已创建的管线/资源不会自动重建，请重载关卡（或切换画质）让改动生效。");
    if state.config.dump_ao_shaders {
        if let Some(d) = logger::addon_dir() {
            txt(&format!(
                "原版 AO 着色器导出已开启：{}（ERRE_AO_*.dxbc）",
                d.display()
            ));
        }
    }
    imgui::spacing();

    // ---------------- GTAO ----------------
    imgui::text(cz!("【GTAO 环境光遮蔽】"));
    let mut enabled = s.enabled.load(Ordering::Relaxed);
    if imgui::checkbox(cz!("启用 GTAO 替换"), &mut enabled) {
        s.enabled.store(enabled, Ordering::Relaxed);
    }
    if imgui::is_item_hovered() {
        imgui::tooltip(cz!("关闭后恢复游戏原生 SSAO，可用来对比画质与帧率"));
    }

    let mut backend = s.ao_backend.load(Ordering::Relaxed).clamp(0, 1);
    let backends = [
        cz!("XeGTAO（单 pass，新算法）"),
        cz!("FSS GTAO（原方案，对照）"),
    ];
    if imgui::combo(cz!("AO 着色器方案"), &mut backend, &backends) {
        s.ao_backend.store(backend, Ordering::Relaxed);
    }
    if imgui::is_item_hovered() {
        imgui::tooltip(cz!("切换后需重载关卡/重启游戏才会重建管线；两种算法都使用游戏自带深度与法线"));
    }

    imgui::begin_disabled(backend != 0);
    let mut strength_pct = (xegtao::strength() * 100.0).round() as i32;
    if imgui::slider_int(cz!("AO 强度"), &mut strength_pct, 0, 150, cz!("%d%%")) {
        xegtao::set_strength(strength_pct as f32 / 100.0);
    }
    if imgui::is_item_hovered() {
        imgui::tooltip(cz!(
            "缩放 AO 压暗程度：100% = 引擎默认映射，越低遮蔽越淡、越高越重（内置默认 62%）"
        ));
    }
    let mut radius_cm = (xegtao::radius() * 100.0).round() as i32;
    if imgui::slider_int(cz!("采样半径（厘米）"), &mut radius_cm, 10, 200, cz!("%d cm")) {
        xegtao::set_radius(radius_cm as f32 / 100.0);
    }
    if imgui::is_item_hovered() {
        imgui::tooltip(cz!("AO 作用的世界空间半径：越小越贴合缝隙，越大越厚重（内置默认 55 cm）"));
    }
    let mut falloff_pct = (xegtao::falloff() * 100.0).round() as i32;
    if imgui::slider_int(cz!("边缘衰减"), &mut falloff_pct, 10, 100, cz!("%d%%")) {
        xegtao::set_falloff(falloff_pct as f32 / 100.0);
    }
    if imgui::is_item_hovered() {
        imgui::tooltip(cz!("遮挡体边缘过渡比例：越大越柔和，越小边界越硬（内置默认 50%）"));
    }
    let mut power_pct = (xegtao::power() * 100.0).round() as i32;
    if imgui::slider_int(cz!("对比度"), &mut power_pct, 50, 400, cz!("%d%%")) {
        xegtao::set_power(power_pct as f32 / 100.0);
    }
    if imgui::is_item_hovered() {
        imgui::tooltip(cz!("可见度指数：越大暗部越深、层次越硬（内置默认 200%）"));
    }
    imgui::end_disabled();
    if backend == 0 {
        if xegtao::LIVE_PATCHED.load(Ordering::Relaxed) > 0 {
            txt("XeGTAO 实时调参已生效：拖动滑块立即改变画面，无需重载。");
        } else {
            txt("实时调参未生效：当前使用着色器内置默认值（62% / 55cm / 50% / 200%）。");
        }
    } else {
        txt("以上参数仅作用于 XeGTAO 后端；当前为 FSS GTAO。");
    }
    imgui::spacing();

    let mut profile = s.profile.load(Ordering::Relaxed);
    let profiles = [
        cz!("仅高画质档（推荐）"),
        cz!("全部画质档（旧行为）"),
        cz!("自定义字节阈值"),
    ];
    if imgui::combo(cz!("替换范围"), &mut profile, &profiles) {
        state.runtime.apply_profile(profile);
    }

    let mut min_bytes = s.min_vanilla_bytes.load(Ordering::Relaxed) as i32;
    imgui::begin_disabled(profile != PROFILE_CUSTOM);
    if imgui::slider_int(
        cz!("最低原版着色器大小"),
        &mut min_bytes,
        0,
        12000,
        cz!("%d 字节"),
    ) {
        s.min_vanilla_bytes
            .store(min_bytes.max(0) as u32, Ordering::Relaxed);
    }
    if imgui::is_item_hovered() {
        imgui::tooltip(cz!(
            "日志中的 8191 / 9199 字节为低画质档，9951 / 10499 字节为高画质档"
        ));
    }
    imgui::end_disabled();

    match profile {
        PROFILE_HIGH_ONLY => txt("仅替换 twin 表记录的原版高画质 AO（9951 / 10499 字节），低画质档交还游戏原生 SSAO。"),
        PROFILE_ALL => txt("所有 AO 画质档都替换为 GTAO：画质最好，但性能开销最大。"),
        _ => txt("按上方字节阈值筛选；建议设为 9900 以跳过低画质档。"),
    }

    imgui::text(cz!("按着色器变体启用（改动后需切换一次 AO 画质或重载关卡）"));
    let mut mask = s.variant_mask.load(Ordering::Relaxed);
    let variant_labels = [
        cz!("基础 AO（ScreenSpaceAO2）"),
        cz!("带法线（WithNormal）"),
        cz!("重投影（ReProj）"),
        cz!("带法线 + 重投影（WithNormalReProj）"),
    ];
    for (i, label) in variant_labels.iter().enumerate() {
        let mut on = mask & (1 << i) != 0;
        if imgui::checkbox(label, &mut on) {
            if on {
                mask |= 1 << i;
            } else {
                mask &= !(1 << i);
            }
            s.variant_mask.store(mask, Ordering::Relaxed);
        }
    }
    imgui::spacing();

    // ---------------- Gloss clamp ----------------
    imgui::text(cz!("【高光截断移除】"));
    let mut gloss_on = s.gloss.load(Ordering::Relaxed);
    if imgui::checkbox(cz!("移除镜面高光 Clamp（RemoveGlossClamp）"), &mut gloss_on) {
        s.gloss.store(gloss_on, Ordering::Relaxed);
    }
    if imgui::is_item_hovered() {
        imgui::tooltip(cz!(
            "替换 29 个 GXLightAcc_* 光照累加像素着色器，去掉高光亮度上限；需重载关卡生效"
        ));
    }
    imgui::spacing();

    // ---------------- Shadow ----------------
    imgui::text(cz!("【阴影增强（实验性）】"));
    let mut depth32 = shadow::DEPTH32.load(Ordering::Relaxed);
    if imgui::checkbox(cz!("阴影深度 32 位（ShadowDepth32）"), &mut depth32) {
        shadow::DEPTH32.store(depth32, Ordering::Relaxed);
    }
    if imgui::is_item_hovered() {
        imgui::tooltip(cz!(
            "R16_TYPELESS 深度提升为 R32_TYPELESS，DSV/PSO 同步改为 D32_FLOAT；需重载关卡，若异常请关闭"
        ));
    }

    let mut bias_pct = shadow::BIAS_PERCENT.load(Ordering::Relaxed) as i32;
    if imgui::slider_int(
        cz!("深度偏置缩放"),
        &mut bias_pct,
        0,
        200,
        cz!("%d%%"),
    ) {
        shadow::BIAS_PERCENT.store(bias_pct.clamp(0, 200) as u32, Ordering::Relaxed);
    }
    if imgui::is_item_hovered() {
        imgui::tooltip(cz!("仅作用于无渲染目标的深度管线；100% = 保持原版，50% = 偏置减半"));
    }

    let mut cull_sel = shadow::CASTER_CULL.load(Ordering::Relaxed) + 1; // -1..2 -> 0..3
    let cull_items = [
        cz!("不修改（默认）"),
        cz!("不剔除（None）"),
        cz!("剔除正面（Front）"),
        cz!("剔除背面（Back）"),
    ];
    if imgui::combo(cz!("阴影投射体剔除模式"), &mut cull_sel, &cull_items) {
        shadow::CASTER_CULL.store((cull_sel - 1).clamp(-1, 2), Ordering::Relaxed);
    }
    if imgui::is_item_hovered() {
        imgui::tooltip(cz!("覆盖 depth-only 管线的光栅化剔除模式；默认不修改"));
    }
    imgui::spacing();

    // ---------------- 日志与保存 ----------------
    let mut logging = s.logging.load(Ordering::Relaxed);
    if imgui::checkbox(cz!("写入详细日志（ERRE.log）"), &mut logging) {
        s.logging.store(logging, Ordering::Relaxed);
        let module = ADDON_MODULE.get().copied().unwrap_or(0) as *mut c_void;
        logger::init(&state.config.log_path, logging, module);
    }
    imgui::same_line();
    if imgui::button(cz!("保存设置")) {
        match state.runtime.save(&state.config, &state.dir) {
            Ok(()) => {
                SAVED_AT.store(1, Ordering::Relaxed);
                logger::log("[ERRE] 设置已保存到 ERRE.ini");
            }
            Err(e) => logger::log(&format!("[ERRE] 保存 ERRE.ini 失败: {}", e)),
        }
    }
    if SAVED_AT.swap(0, Ordering::Relaxed) != 0 {
        imgui::same_line();
        imgui::text(cz!("已保存"));
    }

    // ---------------- 统计 ----------------
    if imgui::collapsing_header(cz!("本次运行统计")) {
        let stats = state.runtime.stats.lock().unwrap_or_else(|e| e.into_inner());
        txt(&format!(
            "AO：已替换 {} 次，已跳过 {} 次；高光截断：已替换 {} 次",
            stats.total_replaced, stats.total_skipped, stats.gloss_replaced
        ));
        if stats.entries.is_empty() {
            txt("尚未检测到 AO 着色器；进入游戏场景后会自动统计。");
        }
        for e in stats.entries.iter().take(12) {
            let label = e.label.as_deref().unwrap_or("未知变体");
            txt(&format!(
                "  {}（{} 字节）：替换 {} 次 / 跳过 {} 次",
                label, e.vanilla_len, e.replaced, e.skipped
            ));
        }
        drop(stats);

        let sh = shadow::snapshot();
        txt(&format!(
            "阴影：已提升 {} 个深度资源，重映射 {} 个视图；PSO DSV32 {} 次 / 偏置 {} 次 / 剔除 {} 次",
            sh.promoted_resources, sh.view_remaps, sh.pso_dsv32, sh.pso_bias, sh.pso_cull
        ));
        if sh.promoted_resources == 0 && sh.pso_dsv32 == 0 {
            txt("阴影增强需在重启游戏或重载关卡前开启，才能作用到新建资源与管线。");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_ao_subobject_only() {
        let cfg = Config::default();
        let twins = twins::load_twins(&cfg, std::path::Path::new("."));
        let gloss_twins: Vec<Twin> = Vec::new();
        let runtime = Runtime::from_config(&cfg);
        assert_eq!(twins.len(), 4);
        let vanilla = b"DXBC\x01\0\0\0".repeat(8);

        let mut ps_desc = ShaderDesc {
            code: vanilla.as_ptr(),
            code_size: vanilla.len(),
            entry_point: std::ptr::null(),
            spec_constants: 0,
            spec_constant_ids: std::ptr::null(),
            spec_constant_values: std::ptr::null(),
        };
        let subobjects = [PipelineSubobject {
            ty: PIPELINE_SUBOBJECT_PIXEL_SHADER,
            count: 1,
            data: &mut ps_desc as *mut ShaderDesc as *mut c_void,
        }];
        let filter = MatchFilter::from_config(&cfg);

        assert!(!unsafe {
            replace_ps(
                1,
                subobjects.as_ptr(),
                &cfg,
                &twins,
                &gloss_twins,
                filter,
                true,
                false,
                &runtime,
            )
        });

        let ao = &twins[0].replacement;
        ps_desc.code = ao.as_ptr();
        ps_desc.code_size = ao.len();
        assert!(unsafe {
            replace_ps(
                1,
                subobjects.as_ptr(),
                &cfg,
                &twins,
                &gloss_twins,
                filter,
                true,
                false,
                &runtime,
            )
        });
        assert_eq!(ps_desc.code, twins[0].replacement.as_ptr());
        assert_eq!(ps_desc.code_size, twins[0].replacement.len());
    }

    #[test]
    fn exact_length_filter_skips_low_quality_variants() {
        let cfg = Config::default();
        let twins = twins::load_twins(&cfg, std::path::Path::new("."));
        let filter = MatchFilter::from_config(&cfg);
        assert!(filter.exact_twin_length);

        // 从日志采集到的真实长度：8191 / 9199 为低画质档，应跳过；
        // 9951 / 10499 与 twin 表 original_len 一致，应替换。
        for &(len, expected) in &[(8191u32, false), (9199, false), (9951, true), (10499, true)] {
            let mut fake = vec![0u8; len as usize];
            fake[0..4].copy_from_slice(b"DXBC");
            let idx = if len == 10499 { 1 } else { 2 };
            let ildn = twins[idx].name.as_bytes();
            // 在 DXBC 中伪造一个 ILDN chunk 以触发名称匹配
            let chunk_off = 32 + 4 * 9;
            fake[20..24].copy_from_slice(&1u32.to_le_bytes());
            fake[24..28].copy_from_slice(&((len - 8) as u32).to_le_bytes());
            fake[28..32].copy_from_slice(&9u32.to_le_bytes());
            for j in 0..9 {
                fake[32 + j * 4..36 + j * 4].copy_from_slice(&(chunk_off as u32).to_le_bytes());
            }
            let chunk_size = (8 + ildn.len() + 1) as u32;
            fake[chunk_off..chunk_off + 4].copy_from_slice(b"ILDN");
            fake[chunk_off + 4..chunk_off + 8].copy_from_slice(&chunk_size.to_le_bytes());
            fake[chunk_off + 8..chunk_off + 8 + ildn.len()].copy_from_slice(ildn);
            assert_eq!(
                matches!(
                    twins::find_replacement_filtered(&fake, &twins, &cfg, filter),
                    twins::MatchOutcome::Replace(..)
                ),
                expected,
                "length={} expected={}",
                len,
                expected
            );
        }
    }

    #[test]
    fn variant_mask_uses_ui_bit_order() {
        let cfg = Config::default();
        let twins = twins::load_twins(&cfg, std::path::Path::new("."));
        // 只启用「基础 AO」（bit0）→ 应只替换 ScreenSpaceAO2（twin idx 2）。
        let filter = MatchFilter {
            exact_twin_length: true,
            min_vanilla_bytes: 9900,
            variant_mask: 0b0001,
            length_tolerance: 32,
        };
        let base = twins
            .iter()
            .position(|t| t.name == "ScreenSpaceAO2")
            .unwrap();
        assert_eq!(base, 2);
        assert!(matches!(
            twins::find_replacement_filtered(&twins[base].replacement, &twins, &cfg, filter),
            twins::MatchOutcome::Replace(..)
        ));
        for (i, twin) in twins.iter().enumerate() {
            if i == base {
                continue;
            }
            assert!(
                matches!(
                    twins::find_replacement_filtered(&twin.replacement, &twins, &cfg, filter),
                    twins::MatchOutcome::Filtered
                ),
                "{} should be filtered",
                twin.name
            );
        }
    }

    #[test]
    fn replaces_gloss_pixel_shader() {
        let cfg = Config::default();
        let gloss_twins = gloss::load();
        let runtime = Runtime::from_config(&cfg);
        let target = gloss_twins
            .iter()
            .find(|t| t.name == "GXLightAcc_DPointLight1")
            .unwrap();
        // 伪造带 ILDN 名称的原版 PS
        let name = r"GR\WIN_D3D12_Pdb\Renderer\Filter\GXLightAcc_DPointLight1.ppo";
        let len = target.original_len as usize;
        let mut fake = vec![0u8; len];
        fake[0..4].copy_from_slice(b"DXBC");
        fake[20..24].copy_from_slice(&1u32.to_le_bytes());
        fake[24..28].copy_from_slice(&((len - 8) as u32).to_le_bytes());
        fake[28..32].copy_from_slice(&9u32.to_le_bytes());
        let chunk_off = 32 + 36;
        for j in 0..9 {
            fake[32 + j * 4..36 + j * 4].copy_from_slice(&(chunk_off as u32).to_le_bytes());
        }
        let chunk_size = (8 + name.len() + 1) as u32;
        fake[chunk_off..chunk_off + 4].copy_from_slice(b"ILDN");
        fake[chunk_off + 4..chunk_off + 8].copy_from_slice(&chunk_size.to_le_bytes());
        fake[chunk_off + 8..chunk_off + 8 + name.len()].copy_from_slice(name.as_bytes());

        let mut ps_desc = ShaderDesc {
            code: fake.as_ptr(),
            code_size: fake.len(),
            entry_point: std::ptr::null(),
            spec_constants: 0,
            spec_constant_ids: std::ptr::null(),
            spec_constant_values: std::ptr::null(),
        };
        let subobjects = [PipelineSubobject {
            ty: PIPELINE_SUBOBJECT_PIXEL_SHADER,
            count: 1,
            data: &mut ps_desc as *mut ShaderDesc as *mut c_void,
        }];
        let empty: Vec<Twin> = Vec::new();
        let filter = MatchFilter::from_config(&cfg);
        assert!(unsafe {
            replace_ps(
                1,
                subobjects.as_ptr(),
                &cfg,
                &empty,
                &gloss_twins,
                filter,
                true,
                true,
                &runtime,
            )
        });
        assert_eq!(ps_desc.code_size, target.replacement_len as usize);
        assert_eq!(runtime.stats.lock().unwrap().gloss_replaced, 1);
    }
}
