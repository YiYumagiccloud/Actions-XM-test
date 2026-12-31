//! XeGTAO 运行时调参注入。
//!
//! 游戏每帧把 `cbSSAOParam2`（寄存器 b2，19 个 float4）推给 AO 着色器。原版四个
//! ScreenSpaceAO2* 着色器只读其中一部分通道，以下通道在所有原版 AO 着色器里都
//! 没有被读取，因此可以在绑定时安全写入用户调参：
//!
//!   P2[18].z = AO 强度      P2[18].w = 半径
//!   P2[17].w = 衰减范围比例  P2[16].z = 对比度（FINAL_POWER）
//!   P2[16].w = 魔数标记（987.5）
//!
//! 只有替换后的 XeGTAO 管线当前被绑定、且目标缓冲内容通过结构校验（原版 AO 着色器
//! 依赖的法线矩阵三行近似单位正交、强度/偏置取值合理）时才会写入；否则着色器读到的
//! 魔数不匹配，自动回退到内置默认值，不会影响其它缓冲或着色器。

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::Mutex;

use crate::logger;
use crate::reshade::{PipelineSubobject, ShaderDesc, PIPELINE_SUBOBJECT_PIXEL_SHADER};
use crate::twins::Twin;

/// `addon_event::init_pipeline`（ReShade 6.x，API 版本 20 起固定）。
pub const EVENT_INIT_PIPELINE: u32 = 26;
/// `addon_event::bind_pipeline`。
pub const EVENT_BIND_PIPELINE: u32 = 42;
/// `addon_event::push_descriptors`。
pub const EVENT_PUSH_DESCRIPTORS: u32 = 47;

const DESC_CONSTANT_BUFFER: u32 = 6;
const MAX_PIPELINES: usize = 8;
/// cbSSAOParam2 的浮点数量：19 个 float4。
pub const CB_WORDS: usize = 19 * 4;
/// 写入 P2[16].w 的标记值，着色器据此判断调参是否已注入。
pub const MAGIC: f32 = 987.5;

/// 可调参数（f32 bits 存储，渲染线程每帧读取，UI 线程实时修改）。
pub static STRENGTH: AtomicU32 = AtomicU32::new(0.62f32.to_bits());
pub static RADIUS: AtomicU32 = AtomicU32::new(0.55f32.to_bits());
pub static FALLOFF: AtomicU32 = AtomicU32::new(0.50f32.to_bits());
pub static POWER: AtomicU32 = AtomicU32::new(2.0f32.to_bits());

/// 成功注入次数；> 0 表示实时调参已生效。
pub static LIVE_PATCHED: AtomicU32 = AtomicU32::new(0);
static SEEN_PUSH: AtomicU32 = AtomicU32::new(0);
static DIAG_LOGS: AtomicU32 = AtomicU32::new(0);
static CUR_AO: AtomicBool = AtomicBool::new(false);
static PIPELINES: [AtomicUsize; MAX_PIPELINES] = [const { AtomicUsize::new(0) }; MAX_PIPELINES];
static BLOBS: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());

pub fn load_params(cfg: &crate::config::Config) {
    STRENGTH.store(cfg.ao_strength.clamp(0.0, 1.5).to_bits(), Ordering::Relaxed);
    RADIUS.store(cfg.ao_radius.clamp(0.05, 3.0).to_bits(), Ordering::Relaxed);
    FALLOFF.store(cfg.ao_falloff.clamp(0.05, 1.0).to_bits(), Ordering::Relaxed);
    POWER.store(cfg.ao_power.clamp(0.5, 4.0).to_bits(), Ordering::Relaxed);
}

pub fn strength() -> f32 {
    f32::from_bits(STRENGTH.load(Ordering::Relaxed))
}
pub fn radius() -> f32 {
    f32::from_bits(RADIUS.load(Ordering::Relaxed))
}
pub fn falloff() -> f32 {
    f32::from_bits(FALLOFF.load(Ordering::Relaxed))
}
pub fn power() -> f32 {
    f32::from_bits(POWER.load(Ordering::Relaxed))
}
pub fn set_strength(v: f32) {
    STRENGTH.store(v.clamp(0.0, 1.5).to_bits(), Ordering::Relaxed);
}
pub fn set_radius(v: f32) {
    RADIUS.store(v.clamp(0.05, 3.0).to_bits(), Ordering::Relaxed);
}
pub fn set_falloff(v: f32) {
    FALLOFF.store(v.clamp(0.05, 1.0).to_bits(), Ordering::Relaxed);
}
pub fn set_power(v: f32) {
    POWER.store(v.clamp(0.5, 4.0).to_bits(), Ordering::Relaxed);
}

/// 记录 XeGTAO 替换表里的着色器字节码范围，用于在 `init_pipeline` 中识别
/// 由本插件替换出来的管线（指针相同或长度相同）。
pub fn set_replacement_blobs(twins: &[Twin]) {
    if let Ok(mut blobs) = BLOBS.lock() {
        blobs.clear();
        for t in twins {
            blobs.push((t.replacement.as_ptr() as usize, t.replacement.len()));
        }
    }
}

fn matches_blob(code_ptr: usize, code_len: usize) -> bool {
    let Ok(blobs) = BLOBS.lock() else {
        return false;
    };
    blobs
        .iter()
        .any(|(p, l)| (*p == code_ptr && *l == code_len) || *l == code_len)
}

/// void (device, layout, subobject_count, subobjects, pipeline)
pub unsafe extern "system" fn on_init_pipeline(
    _device: *mut c_void,
    _layout: u64,
    subobject_count: u32,
    subobjects: *const PipelineSubobject,
    pipeline: u64,
) {
    let handle = pipeline as usize;
    if handle == 0 || subobjects.is_null() || subobject_count == 0 {
        return;
    }
    let mut matched = false;
    for i in 0..subobject_count as usize {
        let obj = &*subobjects.add(i);
        if obj.ty != PIPELINE_SUBOBJECT_PIXEL_SHADER || obj.count < 1 || obj.data.is_null() {
            continue;
        }
        let desc = &*(obj.data as *const ShaderDesc);
        if desc.code.is_null() {
            continue;
        }
        if matches_blob(desc.code as usize, desc.code_size) {
            matched = true;
            break;
        }
    }
    if !matched {
        return;
    }
    for slot in PIPELINES.iter() {
        if slot
            .compare_exchange(0, handle, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        {
            return;
        }
    }
}

/// void (command_list, stages, pipeline)
pub unsafe extern "system" fn on_bind_pipeline(
    _cmd_list: *mut c_void,
    _stages: u32,
    pipeline: u64,
) {
    let h = pipeline as usize;
    let ours = h != 0
        && PIPELINES
            .iter()
            .any(|s| s.load(Ordering::Relaxed) == h);
    CUR_AO.store(ours, Ordering::Relaxed);
}

#[repr(C)]
pub struct DescriptorTableUpdate {
    table: u64,
    binding: u32,
    array_offset: u32,
    count: u32,
    ty: u32,
    descriptors: *const c_void,
}

#[repr(C)]
pub struct BufferRange {
    buffer: u64,
    offset: u64,
    size: u64,
}

/// void (command_list, stages, layout, layout_param, const descriptor_table_update &update)
pub unsafe extern "system" fn on_push_descriptors(
    _cmd_list: *mut c_void,
    _stages: u32,
    _layout: u64,
    layout_param: u32,
    update: *const DescriptorTableUpdate,
) {
    if update.is_null() || !CUR_AO.load(Ordering::Relaxed) {
        return;
    }
    let u = &*update;
    if u.ty != DESC_CONSTANT_BUFFER || u.count != 1 || u.descriptors.is_null() {
        return;
    }
    let range = &*(u.descriptors as *const BufferRange);
    if range.buffer == 0 {
        return;
    }
    let seq = SEEN_PUSH.fetch_add(1, Ordering::Relaxed);
    patch_range(range, layout_param, seq < 8);
}

fn finite_all(v: &[f32]) -> bool {
    v.iter().all(|x| x.is_finite())
}

fn dot3(a: &[f32], b: &[f32]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// 校验缓冲区是否确实为 cbSSAOParam2：原版 AO 着色器把 P2[5..7].xyz 当作
/// 法线→视图空间的矩阵行（正交旋转），配合 P2[9] / P2[17] / P2[18] 的取值范围。
pub fn is_cbssaoparam2(v: &[f32]) -> bool {
    if v.len() < CB_WORDS || !finite_all(&v[..CB_WORDS]) {
        return false;
    }
    let r5 = &v[5 * 4..5 * 4 + 3];
    let r6 = &v[6 * 4..6 * 4 + 3];
    let r7 = &v[7 * 4..7 * 4 + 3];
    let n5 = dot3(r5, r5).sqrt();
    let n6 = dot3(r6, r6).sqrt();
    let n7 = dot3(r7, r7).sqrt();
    for n in [n5, n6, n7] {
        if !(0.5..=2.0).contains(&n) {
            return false;
        }
    }
    let c56 = dot3(r5, r6) / (n5 * n6);
    let c57 = dot3(r5, r7) / (n5 * n7);
    let c67 = dot3(r6, r7) / (n6 * n7);
    if c56.abs() > 0.35 || c57.abs() > 0.35 || c67.abs() > 0.35 {
        return false;
    }
    // 视图矩阵四行不能全零（P2[0..3]）。
    let m = &v[0..16];
    if m.iter().all(|x| x.abs() < 1e-6) {
        return false;
    }
    let strength = v[9 * 4];
    let bias = v[9 * 4 + 1];
    if strength.abs() > 4.0 || bias.abs() > 2.0 {
        return false;
    }
    // P2[17].x = 天空深度阈值（线性深度单位）；P2[18].xy = 近镜头淡出起点/宽度（米）。
    if v[17 * 4] < 0.0 || v[17 * 4] > 1.0e4 {
        return false;
    }
    let near_start = v[18 * 4];
    let near_width = v[18 * 4 + 1];
    if !(0.0..=10.0).contains(&near_start) || !(1e-4..=10.0).contains(&near_width) {
        return false;
    }
    true
}

/// 就地写入四个调参通道 + 魔数；仅当校验通过时调用。
pub fn apply_params(v: &mut [f32]) {
    v[18 * 4 + 2] = strength();
    v[18 * 4 + 3] = radius();
    v[17 * 4 + 3] = falloff();
    v[16 * 4 + 2] = power();
    v[16 * 4 + 3] = MAGIC;
}

/// 通过 ID3D12Resource 的 COM 虚表调用 Map/Unmap（vtable: 8 = Map, 9 = Unmap），
/// 直接改写游戏上传堆里当前帧的常量缓冲数据。ReShade 的 `api::resource` 句柄
/// 就是原始 ID3D12Resource 指针（见 ReShade d3d12_impl_type_convert.hpp）。
unsafe fn patch_range(range: &BufferRange, layout_param: u32, diag: bool) {
    let obj = range.buffer as *mut c_void;
    let vtbl = *(obj as *const *const *const c_void);
    if vtbl.is_null() {
        return;
    }
    let map_fn: extern "system" fn(*mut c_void, u32, *const c_void, *mut *mut c_void) -> i32 =
        std::mem::transmute(*vtbl.add(8));
    let mut data: *mut c_void = std::ptr::null_mut();
    let hr = map_fn(obj, 0, std::ptr::null(), &mut data);
    if hr < 0 || data.is_null() {
        return;
    }
    let base = (data as *mut u8).add(range.offset as usize) as *mut f32;
    let vals = std::slice::from_raw_parts_mut(base, CB_WORDS);
    let ok = is_cbssaoparam2(vals);
    if ok {
        apply_params(vals);
    }
    let unmap_fn: extern "system" fn(*mut c_void, u32, *const c_void) =
        std::mem::transmute(*vtbl.add(9));
    unmap_fn(obj, 0, std::ptr::null());

    if ok {
        let n = LIVE_PATCHED.fetch_add(1, Ordering::Relaxed);
        if n == 0 {
            logger::log(&format!(
                "[ERRE] xegtao live params active: strength={:.2} radius={:.2} falloff={:.2} power={:.2} (param={} offset={})",
                strength(),
                radius(),
                falloff(),
                power(),
                layout_param,
                range.offset
            ));
        }
    } else if diag && DIAG_LOGS.fetch_add(1, Ordering::Relaxed) < 8 {
        logger::log(&format!(
            "[ERRE] xegtao cb candidate param={} offset={} rejected: v9=({:.3},{:.3}) v17x={:.3} v18=({:.3},{:.3}) rowN=({:.3},{:.3},{:.3})",
            layout_param,
            range.offset,
            vals[9 * 4],
            vals[9 * 4 + 1],
            vals[17 * 4],
            vals[18 * 4],
            vals[18 * 4 + 1],
            dot3(&vals[20..23], &vals[20..23]).sqrt(),
            dot3(&vals[24..27], &vals[24..27]).sqrt(),
            dot3(&vals[28..31], &vals[28..31]).sqrt(),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_cb() -> Vec<f32> {
        let mut v = vec![0.0f32; CB_WORDS];
        // 单位矩阵行（正交）
        v[5 * 4] = 1.0;
        v[6 * 4 + 1] = 1.0;
        v[7 * 4 + 2] = 1.0;
        v[0] = 1.0;
        v[9 * 4] = 1.0;
        v[17 * 4] = 0.01;
        v[18 * 4] = 0.2;
        v[18 * 4 + 1] = 0.3;
        v
    }

    #[test]
    fn accepts_cbssaoparam2_layout_and_writes_only_free_lanes() {
        let mut v = sample_cb();
        assert!(is_cbssaoparam2(&v));
        apply_params(&mut v);
        assert_eq!(v[18 * 4 + 2], strength());
        assert_eq!(v[18 * 4 + 3], radius());
        assert_eq!(v[17 * 4 + 3], falloff());
        assert_eq!(v[16 * 4 + 2], power());
        assert_eq!(v[16 * 4 + 3], MAGIC);
        // 原版字段不被破坏
        assert_eq!(v[9 * 4], 1.0);
        assert_eq!(v[18 * 4], 0.2);
        assert_eq!(v[18 * 4 + 1], 0.3);
    }

    #[test]
    fn rejects_other_buffers() {
        let zeros = vec![0.0f32; CB_WORDS];
        assert!(!is_cbssaoparam2(&zeros));
        let mut v = sample_cb();
        *v.get_mut(6 * 4 + 1).unwrap() = 0.0; // 非正交行
        assert!(!is_cbssaoparam2(&v));
        assert!(!is_cbssaoparam2(&v[..50]));
    }

    #[test]
    fn params_roundtrip_and_clamp() {
        let mut c = crate::config::Config::default();
        c.ao_strength = 0.75;
        c.ao_radius = 0.8;
        c.ao_falloff = 0.3;
        c.ao_power = 2.5;
        load_params(&c);
        assert!((strength() - 0.75).abs() < 1e-6);
        assert!((radius() - 0.8).abs() < 1e-6);
        assert!((falloff() - 0.3).abs() < 1e-6);
        assert!((power() - 2.5).abs() < 1e-6);
        set_radius(99.0);
        assert_eq!(radius(), 3.0);
        load_params(&crate::config::Config::default());
    }
}
