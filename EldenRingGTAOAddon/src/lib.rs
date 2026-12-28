//! ReShade 6 add-on (gtao.addon64)：为《艾尔登法环》替换可见性位掩码 GTAO，
//! 并在 ReShade「插件」页提供中文性能调优面板。
//!
//! 仅使用官方 addon_event::create_pipeline / ReShadeRegisterOverlay /
//! ReShadeGetImGuiFunctionTable，不写系统 DLL、不代理 D3D12、不改游戏内存。

mod config;
mod imgui;
mod logger;
mod reshade;
mod settings;
mod twins;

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
    let runtime = Runtime::from_config(&config);

    logger::log(&format!(
        "[gtao-addon] init: enabled={} exact_twin_length={} min_vanilla_bytes={} variant_mask=0x{:02x} variants={} (ReShade create_pipeline={})",
        config.enabled,
        config.exact_twin_length,
        config.min_vanilla_bytes,
        config.variant_mask,
        twins.len(),
        reshade::EVENT_CREATE_PIPELINE
    ));
    logger::log(&format!(
        "[gtao-addon] ui: overlay_api={} imgui_export={} imgui_table={} ready={}",
        reshade::overlay_api_available(),
        imgui_func.is_some(),
        imgui::bound_version(),
        imgui_bound
    ));

    let _ = STATE.set(State {
        config,
        dir,
        twins,
        runtime,
    });
    reshade::register_event(
        addon,
        reshade::EVENT_CREATE_PIPELINE,
        on_create_pipeline as *mut c_void,
    );
    // 参考 RenoDX：注册独立命名窗口，按 Home 打开 ReShade 后直接可见；
    // 同时保留 title = null，使「插件」页本插件条目下也有同一套设置。
    let named_ok = reshade::register_overlay_for_addon(
        addon,
        cz!("GTAO 环境光遮蔽 - 性能调优").as_ptr(),
        on_overlay as *mut c_void,
    );
    let settings_ok = reshade::register_overlay(std::ptr::null(), on_overlay as *mut c_void);
    logger::log(&format!(
        "[gtao-addon] ui: named_overlay={} settings_overlay={} (按 Home 打开 ReShade 界面)",
        named_ok, settings_ok
    ));
    true
}

/// ReShade add-on 卸载入口：void AddonUninit(HMODULE addon, HMODULE reshade)。
#[no_mangle]
pub extern "system" fn AddonUninit(addon: *mut c_void, _reshade: *mut c_void) {
    reshade::unregister_overlay_for_addon(
        addon,
        cz!("GTAO 环境光遮蔽 - 性能调优").as_ptr(),
        on_overlay as *mut c_void,
    );
    reshade::unregister_overlay(std::ptr::null(), on_overlay as *mut c_void);
    reshade::unregister_event(
        addon,
        reshade::EVENT_CREATE_PIPELINE,
        on_create_pipeline as *mut c_void,
    );
    reshade::unregister_addon(addon);
    logger::log("[gtao-addon] unloaded");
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
    let filter = MatchFilter {
        exact_twin_length: s.exact_twin_length.load(Ordering::Relaxed),
        min_vanilla_bytes: s.min_vanilla_bytes.load(Ordering::Relaxed),
        variant_mask: s.variant_mask.load(Ordering::Relaxed),
        length_tolerance: 32,
    };
    replace_ps(
        subobject_count,
        subobjects,
        &state.config,
        &state.twins,
        filter,
        &state.runtime,
    )
}

/// 返回是否替换了 PS；同时把每个 AO 变体的替换/跳过情况计入统计。
unsafe fn replace_ps(
    subobject_count: u32,
    subobjects: *const PipelineSubobject,
    cfg: &Config,
    twin_list: &[Twin],
    filter: MatchFilter,
    runtime: &Runtime,
) -> bool {
    if twin_list.is_empty() || subobjects.is_null() {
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
        match twins::find_replacement_filtered(ps, twin_list, cfg, filter) {
            twins::MatchOutcome::Replace(replacement, _) => {
                desc.code = replacement.as_ptr();
                desc.code_size = replacement.len();
                runtime.record_hit(ps.len() as u32, true);
                logger::log(&format!(
                    "[gtao-addon] replaced PS ({} -> {} bytes) via create_pipeline",
                    ps.len(),
                    replacement.len()
                ));
                return true;
            }
            twins::MatchOutcome::Filtered => {
                runtime.record_hit(ps.len() as u32, false);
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
/// ReShade 已在外层 BeginChild 中，因此这里只绘制控件。
unsafe extern "system" fn on_overlay(_runtime: *mut c_void) {
    if !OVERLAY_SEEN.swap(true, Ordering::Relaxed) {
        logger::log(&format!(
            "[gtao-addon] overlay callback fired (imgui_table={}, ready={})",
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

    imgui::text(cz!("环境光遮蔽增强（GTAO）—— 中文性能调优面板"));
    imgui::separator();

    let mut enabled = s.enabled.load(Ordering::Relaxed);
    if imgui::checkbox(cz!("启用 GTAO 替换"), &mut enabled) {
        s.enabled.store(enabled, Ordering::Relaxed);
    }
    if imgui::is_item_hovered() {
        imgui::tooltip(cz!("关闭后恢复游戏原生 SSAO，可用来对比画质与帧率"));
    }
    txt("修改后请在游戏内切换一次 AO 画质（或重载关卡），让游戏重建管线生效。");
    imgui::spacing();

    imgui::text(cz!("画质档位过滤（解决游戏内 AO 质量失效与卡顿）"));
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
        PROFILE_HIGH_ONLY => txt("仅替换 twin 表记录的原版高画质 AO，低画质档交还游戏原生 SSAO。"),
        PROFILE_ALL => txt("所有 AO 画质档都替换为 GTAO：画质最好，但性能开销最大。"),
        _ => txt("按下方字节阈值筛选；建议设为 9900 以跳过低画质档。"),
    }
    imgui::spacing();

    imgui::text(cz!("按着色器变体启用"));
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

    let mut logging = s.logging.load(Ordering::Relaxed);
    if imgui::checkbox(cz!("写入详细日志（gtao_addon.log）"), &mut logging) {
        s.logging.store(logging, Ordering::Relaxed);
        let module = ADDON_MODULE.get().copied().unwrap_or(0) as *mut c_void;
        logger::init(&state.config.log_path, logging, module);
    }
    imgui::same_line();
    if imgui::button(cz!("保存设置")) {
        match state.runtime.save(&state.config, &state.dir) {
            Ok(()) => {
                SAVED_AT.store(1, Ordering::Relaxed);
                logger::log("[gtao-addon] 设置已保存到 gtao.ini");
            }
            Err(e) => logger::log(&format!("[gtao-addon] 保存 gtao.ini 失败: {}", e)),
        }
    }
    if SAVED_AT.swap(0, Ordering::Relaxed) != 0 {
        imgui::same_line();
        imgui::text(cz!("已保存"));
    }

    if imgui::collapsing_header(cz!("本次运行命中统计（按原版着色器大小）")) {
        let stats = state.runtime.stats.lock().unwrap_or_else(|e| e.into_inner());
        txt(&format!(
            "已替换 {} 次，已跳过 {} 次",
            stats.total_replaced, stats.total_skipped
        ));
        if stats.entries.is_empty() {
            txt("尚未检测到 AO 着色器；进入游戏场景后会自动统计。");
        }
        for e in stats.entries.iter().take(12) {
            txt(&format!(
                "  {} 字节：替换 {} 次 / 跳过 {} 次",
                e.vanilla_len, e.replaced, e.skipped
            ));
        }
        imgui::separator();
        txt("若仍卡顿：选「仅高画质档」，或在游戏内把 AO 设为「高」而非「最大」。");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_ao_subobject_only() {
        let cfg = Config::default();
        let twins = twins::load_twins(&cfg, std::path::Path::new("."));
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

        assert!(!unsafe { replace_ps(1, subobjects.as_ptr(), &cfg, &twins, filter, &runtime) });

        let ao = &twins[0].replacement;
        ps_desc.code = ao.as_ptr();
        ps_desc.code_size = ao.len();
        assert!(unsafe { replace_ps(1, subobjects.as_ptr(), &cfg, &twins, filter, &runtime) });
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
}
