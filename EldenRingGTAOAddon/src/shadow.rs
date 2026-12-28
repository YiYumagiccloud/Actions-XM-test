//! FSS `ShadowDepth32` / `ShadowDepthBiasScale` / `ShadowCasterCull` 的 add-on 实现。
//!
//! 与 FSS 相同的思路，但通过 ReShade 官方事件完成，不写系统 DLL：
//!   * `create_resource`      ：R16_TYPELESS 深度纹理 → R32_TYPELESS
//!   * `init_resource`        ：记录被提升的资源句柄
//!   * `create_resource_view` ：被提升资源的 D16_UNORM DSV → D32_FLOAT，
//!                              R16_UNORM / R16_FLOAT SRV → R32_FLOAT
//!   * `create_pipeline`      ：depth-only 管线的 DSV D16_UNORM → D32_FLOAT，
//!                              可选缩放 DepthBias / SlopeScaledDepthBias，可选覆盖 CullMode
//!
//! 注意：ShadowDepth32 在 ReShade 里无法区分 placed / committed 资源，
//! 若 placed 堆空间不足以容纳 R32 资源，创建会失败，因此默认关闭、标注实验性。

use std::cell::Cell;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::logger;
use crate::reshade::PipelineSubobject;

pub const EVENT_CREATE_RESOURCE: u32 = 15;
pub const EVENT_INIT_RESOURCE: u32 = 14;
pub const EVENT_DESTROY_RESOURCE: u32 = 16;
pub const EVENT_CREATE_RESOURCE_VIEW: u32 = 18;

const RESOURCE_TYPE_TEXTURE_2D: u32 = 3;
const USAGE_DEPTH_STENCIL: u32 = 0x30;
const USAGE_RENDER_TARGET: u32 = 0x4;
const USAGE_SHADER_RESOURCE: u32 = 0xC0;

const FORMAT_R32_TYPELESS: u32 = 39;
const FORMAT_D32_FLOAT: u32 = 40;
const FORMAT_R32_FLOAT: u32 = 41;
const FORMAT_R16_TYPELESS: u32 = 53;
const FORMAT_R16_FLOAT: u32 = 54;
const FORMAT_D16_UNORM: u32 = 55;
const FORMAT_R16_UNORM: u32 = 56;

const SUBOBJECT_RASTERIZER_STATE: u32 = 10;
const SUBOBJECT_DEPTH_STENCIL_STATE: u32 = 11;
const SUBOBJECT_DEPTH_STENCIL_FORMAT: u32 = 13;
const SUBOBJECT_RENDER_TARGET_FORMATS: u32 = 14;

/// 运行时开关（由中文面板修改）。
pub static DEPTH32: AtomicBool = AtomicBool::new(false);
/// 深度偏置缩放百分比（100 = 不修改）。
pub static BIAS_PERCENT: AtomicU32 = AtomicU32::new(100);
/// 阴影投射体剔除模式：-1 = 不修改，0 = none，1 = front，2 = back。
pub static CASTER_CULL: AtomicI32 = AtomicI32::new(-1);

static PROMOTED: OnceLock<Mutex<HashSet<u64>>> = OnceLock::new();

static RES_PROMOTED: AtomicU32 = AtomicU32::new(0);
static RES_DONE: AtomicU32 = AtomicU32::new(0);
static VIEWS_REMAPPED: AtomicU32 = AtomicU32::new(0);
static PSO_DSV32: AtomicU32 = AtomicU32::new(0);
static PSO_BIAS: AtomicU32 = AtomicU32::new(0);
static PSO_CULL: AtomicU32 = AtomicU32::new(0);
static LOG_LIMIT: AtomicU32 = AtomicU32::new(24);

thread_local! {
    /// 当前线程刚在 create_resource 里提升了资源，等待 init_resource 记录句柄。
    static PENDING_PROMOTION: Cell<bool> = const { Cell::new(false) };
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ResourceDesc {
    pub ty: u32,
    pub _pad0: u32,
    pub width: u32,
    pub height: u32,
    pub depth_or_layers: u16,
    pub levels: u16,
    pub format: u32,
    pub samples: u16,
    pub _pad1: u16,
    pub _pad2: u32,
    pub heap: u32,
    pub usage: u32,
    pub flags: u32,
    pub _pad3: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ResourceViewDesc {
    pub ty: u32,
    pub format: u32,
    pub data: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RasterizerDesc {
    pub fill_mode: u32,
    pub cull_mode: u32,
    pub front_counter_clockwise: u8,
    pub _pad0: u8,
    pub _pad1: u8,
    pub _pad2: u8,
    pub depth_bias: f32,
    pub depth_bias_clamp: f32,
    pub slope_scaled_depth_bias: f32,
    pub depth_clip_enable: u8,
    pub scissor_enable: u8,
    pub multisample_enable: u8,
    pub antialiased_line_enable: u8,
    pub conservative_rasterization: u32,
}

#[derive(Clone, Copy, Default)]
pub struct ShadowSnapshot {
    pub promoted_resources: u32,
    pub view_remaps: u32,
    pub pso_dsv32: u32,
    pub pso_bias: u32,
    pub pso_cull: u32,
}

pub fn snapshot() -> ShadowSnapshot {
    ShadowSnapshot {
        promoted_resources: RES_PROMOTED.load(Ordering::Relaxed),
        view_remaps: VIEWS_REMAPPED.load(Ordering::Relaxed),
        pso_dsv32: PSO_DSV32.load(Ordering::Relaxed),
        pso_bias: PSO_BIAS.load(Ordering::Relaxed),
        pso_cull: PSO_CULL.load(Ordering::Relaxed),
    }
}

fn log_once(msg: &str) {
    if LOG_LIMIT
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |v| {
            if v > 0 {
                Some(v - 1)
            } else {
                None
            }
        })
        .is_ok()
    {
        logger::log(msg);
    }
}

/// 事件 15：R16_TYPELESS 深度纹理提升为 R32_TYPELESS。
pub unsafe fn on_create_resource(desc: *mut ResourceDesc) -> bool {
    PENDING_PROMOTION.with(|p| p.set(false));
    if desc.is_null() || !DEPTH32.load(Ordering::Relaxed) {
        return false;
    }
    let d = &mut *desc;
    if d.ty != RESOURCE_TYPE_TEXTURE_2D
        || d.format != FORMAT_R16_TYPELESS
        || d.usage & USAGE_DEPTH_STENCIL == 0
        || d.usage & USAGE_RENDER_TARGET != 0
        || d.samples > 1
    {
        return false;
    }
    d.format = FORMAT_R32_TYPELESS;
    PENDING_PROMOTION.with(|p| p.set(true));
    RES_DONE.fetch_add(1, Ordering::Relaxed);
    log_once(&format!(
        "[gtao-shadow] promote resource R16_TYPELESS -> R32_TYPELESS ({}x{}, layers={}, levels={})",
        d.width, d.height, d.depth_or_layers, d.levels
    ));
    true
}

/// 事件 14：资源创建成功后记录被提升的资源句柄。
pub unsafe fn on_init_resource(desc: *const ResourceDesc, resource: u64) {
    let pending = PENDING_PROMOTION.with(|p| p.replace(false));
    if !pending || desc.is_null() {
        return;
    }
    let d = &*desc;
    if d.format == FORMAT_R32_TYPELESS && d.usage & USAGE_DEPTH_STENCIL != 0 {
        let m = PROMOTED.get_or_init(|| Mutex::new(HashSet::new()));
        if let Ok(mut set) = m.lock() {
            set.insert(resource);
        }
        let n = RES_PROMOTED.fetch_add(1, Ordering::Relaxed) + 1;
        log_once(&format!(
            "[gtao-shadow] promoted resource #{} handle=0x{:x}",
            n, resource
        ));
    }
}

/// 事件 16：资源销毁时移除记录。
pub fn on_destroy_resource(resource: u64) {
    let m = PROMOTED.get_or_init(|| Mutex::new(HashSet::new()));
    if let Ok(mut set) = m.lock() {
        set.remove(&resource);
    }
}

fn is_promoted(resource: u64) -> bool {
    PROMOTED
        .get()
        .and_then(|m| m.lock().ok())
        .map(|set| set.contains(&resource))
        .unwrap_or(false)
}

/// 事件 18：把被提升资源的视图格式同步到 R32 族。
pub unsafe fn on_create_resource_view(
    resource: u64,
    usage: u32,
    desc: *mut ResourceViewDesc,
) -> bool {
    if desc.is_null() || !is_promoted(resource) {
        return false;
    }
    let d = &mut *desc;
    let new_format = if usage & USAGE_DEPTH_STENCIL != 0 {
        (d.format == FORMAT_D16_UNORM).then_some(FORMAT_D32_FLOAT)
    } else if usage & USAGE_SHADER_RESOURCE != 0 {
        (d.format == FORMAT_R16_UNORM || d.format == FORMAT_R16_FLOAT).then_some(FORMAT_R32_FLOAT)
    } else {
        None
    };
    match new_format {
        Some(f) => {
            log_once(&format!(
                "[gtao-shadow] remap view format {} -> {} on promoted handle=0x{:x}",
                d.format, f, resource
            ));
            d.format = f;
            VIEWS_REMAPPED.fetch_add(1, Ordering::Relaxed);
            true
        }
        None => false,
    }
}

/// 事件 27 的一部分：对 depth-only 管线应用 DSV 格式、bias 缩放、剔除模式。
pub unsafe fn on_create_pipeline(
    subobject_count: u32,
    subobjects: *const PipelineSubobject,
) -> bool {
    if subobjects.is_null() || subobject_count == 0 {
        return false;
    }
    let dsv_fmt = DEPTH32.load(Ordering::Relaxed);
    let bias_pct = BIAS_PERCENT.load(Ordering::Relaxed);
    let cull = CASTER_CULL.load(Ordering::Relaxed);
    if !dsv_fmt && bias_pct == 100 && cull < 0 {
        return false;
    }

    let mut dsv_ptr: Option<*mut u32> = None;
    let mut raster_ptr: Option<*mut RasterizerDesc> = None;
    let mut has_depth_state = false;
    let mut has_render_target = false;

    for i in 0..subobject_count as usize {
        let obj = &*subobjects.add(i);
        if obj.count == 0 || obj.data.is_null() {
            continue;
        }
        match obj.ty {
            SUBOBJECT_DEPTH_STENCIL_FORMAT if obj.count >= 1 => {
                dsv_ptr = Some(obj.data as *mut u32);
            }
            SUBOBJECT_DEPTH_STENCIL_STATE => has_depth_state = true,
            SUBOBJECT_RASTERIZER_STATE if obj.count >= 1 => {
                raster_ptr = Some(obj.data as *mut RasterizerDesc);
            }
            SUBOBJECT_RENDER_TARGET_FORMATS => {
                has_render_target = true;
            }
            _ => {}
        }
    }

    // 仅处理 depth-only 管线（无有效渲染目标）。
    let depth_only = (dsv_ptr.is_some() || has_depth_state) && !has_render_target;
    if !depth_only {
        return false;
    }

    let mut modified = false;
    if dsv_fmt {
        if let Some(p) = dsv_ptr {
            if *p == FORMAT_D16_UNORM {
                *p = FORMAT_D32_FLOAT;
                PSO_DSV32.fetch_add(1, Ordering::Relaxed);
                log_once("[gtao-shadow] PSO DSV D16_UNORM -> D32_FLOAT");
                modified = true;
            }
        }
    }
    if let Some(r) = raster_ptr {
        let r = &mut *r;
        if bias_pct != 100 {
            let scale = bias_pct as f32 / 100.0;
            r.depth_bias *= scale;
            r.slope_scaled_depth_bias *= scale;
            PSO_BIAS.fetch_add(1, Ordering::Relaxed);
            modified = true;
        }
        if (0..=2).contains(&cull) && r.cull_mode != cull as u32 {
            r.cull_mode = cull as u32;
            PSO_CULL.fetch_add(1, Ordering::Relaxed);
            log_once(&format!("[gtao-shadow] PSO cull_mode -> {}", cull));
            modified = true;
        }
    }
    modified
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reshade::{PipelineSubobject, PIPELINE_SUBOBJECT_PIXEL_SHADER};
    use std::mem::size_of;

    #[test]
    fn layout_matches_reshade_sdk() {
        assert_eq!(size_of::<ResourceDesc>(), 48);
        assert_eq!(size_of::<ResourceViewDesc>(), 24);
        assert_eq!(size_of::<RasterizerDesc>(), 32);
    }

    #[test]
    fn promotes_depth_and_remaps_views_and_pipeline() {
        // 重置全局状态（测试串行执行）
        DEPTH32.store(true, Ordering::Relaxed);
        BIAS_PERCENT.store(50, Ordering::Relaxed);
        CASTER_CULL.store(1, Ordering::Relaxed);
        PROMOTED.get_or_init(|| Mutex::new(HashSet::new())).lock().unwrap().clear();

        unsafe {
            // 1. R16 depth resource -> R32
            let mut rd = ResourceDesc {
                ty: RESOURCE_TYPE_TEXTURE_2D,
                width: 4096,
                height: 4096,
                depth_or_layers: 1,
                levels: 1,
                format: FORMAT_R16_TYPELESS,
                samples: 1,
                heap: 1,
                usage: USAGE_DEPTH_STENCIL | USAGE_SHADER_RESOURCE,
                ..Default::default()
            };
            assert!(on_create_resource(&mut rd));
            assert_eq!(rd.format, FORMAT_R32_TYPELESS);

            // 2. init 记录句柄（create_resource 与 init_resource 之间不允许插入其它创建）
            on_init_resource(&rd, 0x1234);
            assert!(is_promoted(0x1234));

            // 非深度目标不处理
            let mut color = ResourceDesc {
                ty: RESOURCE_TYPE_TEXTURE_2D,
                format: FORMAT_R16_TYPELESS,
                usage: USAGE_RENDER_TARGET,
                samples: 1,
                ..Default::default()
            };
            assert!(!on_create_resource(&mut color));

            // 3. DSV 重映射
            let mut vd = ResourceViewDesc {
                ty: 4,
                format: FORMAT_D16_UNORM,
                data: [0; 4],
            };
            assert!(on_create_resource_view(0x1234, USAGE_DEPTH_STENCIL, &mut vd));
            assert_eq!(vd.format, FORMAT_D32_FLOAT);

            // SRV 重映射
            let mut srvd = ResourceViewDesc {
                ty: 4,
                format: FORMAT_R16_UNORM,
                data: [0; 4],
            };
            assert!(on_create_resource_view(0x1234, USAGE_SHADER_RESOURCE, &mut srvd));
            assert_eq!(srvd.format, FORMAT_R32_FLOAT);

            // 非提升资源不动
            let mut other = ResourceViewDesc {
                ty: 4,
                format: FORMAT_D16_UNORM,
                data: [0; 4],
            };
            assert!(!on_create_resource_view(0x9999, USAGE_DEPTH_STENCIL, &mut other));
            assert_eq!(other.format, FORMAT_D16_UNORM);

            // 4. PSO 修改：depth-only
            let mut fmt: u32 = FORMAT_D16_UNORM;
            let mut raster = RasterizerDesc {
                fill_mode: 0,
                cull_mode: 2,
                front_counter_clockwise: 0,
                _pad0: 0,
                _pad1: 0,
                _pad2: 0,
                depth_bias: 1000.0,
                depth_bias_clamp: 0.0,
                slope_scaled_depth_bias: 2.0,
                depth_clip_enable: 1,
                scissor_enable: 0,
                multisample_enable: 0,
                antialiased_line_enable: 0,
                conservative_rasterization: 0,
            };
            let subs = [
                PipelineSubobject {
                    ty: SUBOBJECT_DEPTH_STENCIL_FORMAT,
                    count: 1,
                    data: &mut fmt as *mut u32 as *mut std::ffi::c_void,
                },
                PipelineSubobject {
                    ty: SUBOBJECT_RASTERIZER_STATE,
                    count: 1,
                    data: &mut raster as *mut RasterizerDesc as *mut std::ffi::c_void,
                },
            ];
            assert!(on_create_pipeline(subs.len() as u32, subs.as_ptr()));
            assert_eq!(fmt, FORMAT_D32_FLOAT);
            assert!((raster.depth_bias - 500.0).abs() < f32::EPSILON);
            assert!((raster.slope_scaled_depth_bias - 1.0).abs() < f32::EPSILON);
            assert_eq!(raster.cull_mode, 1);

            // 有渲染目标的管线不改
            let mut rt: u32 = 28;
            let subs2 = [
                PipelineSubobject {
                    ty: SUBOBJECT_DEPTH_STENCIL_FORMAT,
                    count: 1,
                    data: &mut fmt as *mut u32 as *mut std::ffi::c_void,
                },
                PipelineSubobject {
                    ty: SUBOBJECT_RENDER_TARGET_FORMATS,
                    count: 1,
                    data: &mut rt as *mut u32 as *mut std::ffi::c_void,
                },
            ];
            assert!(!on_create_pipeline(subs2.len() as u32, subs2.as_ptr()));

            // 非 depth-only 的 PS 子对象存在时也不误判（无 DSV）
            let subs3 = [PipelineSubobject {
                ty: PIPELINE_SUBOBJECT_PIXEL_SHADER,
                count: 1,
                data: std::ptr::null_mut(),
            }];
            assert!(!on_create_pipeline(1, subs3.as_ptr()));
        }

        DEPTH32.store(false, Ordering::Relaxed);
        BIAS_PERCENT.store(100, Ordering::Relaxed);
        CASTER_CULL.store(-1, Ordering::Relaxed);
    }
}
