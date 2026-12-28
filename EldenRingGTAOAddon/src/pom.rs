//! 固定材质 POM（视差遮蔽贴图）最小可行性实验。
//!
//! 思路与 FSS 的 POM twin 一致，但只使用 ReShade 官方 add-on API：
//!   1. `create_pipeline_layout`：给材质根签名追加两个 `space1` 的 CBV 描述符表
//!      （b8 = `pom.cbScene`，b13 = `pom.cbParam`），由 ReShade 重建根签名；
//!   2. `create_pipeline`：把 `er_pom_twins.bin` 里的 G-buffer POM 像素着色器
//!      换进原版材质 PSO；
//!   3. `bind_descriptor_tables` / `push_descriptors`：偷看游戏绑定的
//!      `b8 space0` 场景常量缓冲（invViewProj / 相机位置 / 屏幕倒数尺寸），
//!      把它的描述符拷进我们自己分配的描述符表；
//!   4. 每个 POM 绘制前用 `bind_descriptor_tables` 绑定这两张表（ReShade 6.1–6.4）。
//!
//! 这是为「先验证 addon 形态下行不行」而做的最小实现：材质与参数固定，
//! 不包含 Material Studio 的逐材质调参、高度图烘焙和 UI 交互。

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::config::Config;
use crate::logger;
use crate::reshade::PipelineSubobject;
use crate::twins;

const POM_BIN: &[u8] = include_bytes!("../assets/er_pom_twins.bin");

// ---- addon_event 数值（ReShade API 20，6.8.0/6.9.x 一致） ----
pub const EVENT_INIT_DEVICE: u32 = 0;
pub const EVENT_INIT_PIPELINE: u32 = 26;
pub const EVENT_DESTROY_PIPELINE: u32 = 28;
pub const EVENT_INIT_PIPELINE_LAYOUT: u32 = 29;
pub const EVENT_CREATE_PIPELINE_LAYOUT: u32 = 30;
pub const EVENT_DESTROY_PIPELINE_LAYOUT: u32 = 31;
pub const EVENT_BIND_PIPELINE: u32 = 42;
pub const EVENT_PUSH_DESCRIPTORS: u32 = 47;
pub const EVENT_BIND_DESCRIPTOR_TABLES: u32 = 48;
pub const EVENT_DRAW: u32 = 52;
pub const EVENT_DRAW_INDEXED: u32 = 53;

// ---- ReShade 接口虚表槽位（api_object 3 个 + 基类） ----
// device  : api_object(3) 之后按 reshade_api_device.hpp 声明顺序
const DEV_VT_CREATE_RESOURCE: usize = 3 + 5;
const DEV_VT_DESTROY_RESOURCE: usize = 3 + 6;
const DEV_VT_MAP_BUFFER_REGION: usize = 3 + 12;
const DEV_VT_UNMAP_BUFFER_REGION: usize = 3 + 13;
const DEV_VT_ALLOCATE_DESCRIPTOR_TABLES: usize = 3 + 22;
const DEV_VT_COPY_DESCRIPTOR_TABLES: usize = 3 + 25;
const DEV_VT_UPDATE_DESCRIPTOR_TABLES: usize = 3 + 26;
// command_list : api_object(3) + device_object::get_device(1) 之后按 6.1–6.4 头文件顺序
// （barrier, begin_render_pass, end_render_pass, bind_render_targets_and_depth_stencil,
//  bind_pipeline, bind_pipeline_states, bind_viewports, bind_scissor_rects, push_constants,
//  push_descriptors, bind_descriptor_tables, ...）
const CMD_VT_BIND_DESCRIPTOR_TABLES: usize = 4 + 10;

const SHADER_STAGE_PIXEL: u32 = 0x10;
const DESC_TYPE_CONSTANT_BUFFER: u32 = 6;

const FORMAT_RESOURCE_TYPE_BUFFER: u32 = 1;
const MEMORY_HEAP_UPLOAD: u32 = 2;
const USAGE_CONSTANT_BUFFER: u32 = 0x8000;
/// `resource_usage::cpu_access` = vertex_buffer(0x1) | index_buffer(0x2) | shader_resource(0xC0)
/// | indirect_argument(0x200) | copy_source(0x800)
const USAGE_CPU_ACCESS: u32 = 0x0AC3;
const MAP_ACCESS_WRITE_ONLY: u32 = 2;

/// 与 `api::pipeline_layout_param` 相同大小/对齐的原始视图（Windows x64：40 字节）。
#[repr(C, align(8))]
#[derive(Clone, Copy)]
struct LayoutParam {
    ty: u32,
    _pad: u32,
    data: [u8; 32],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct DescriptorRange {
    binding: u32,
    dx_register_index: u32,
    dx_register_space: u32,
    count: u32,
    visibility: u32,
    array_size: u32,
    ty: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct BufferRange {
    buffer: u64,
    offset: u64,
    size: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct DescTableUpdate {
    table: u64,
    binding: u32,
    array_offset: u32,
    count: u32,
    ty: u32,
    descriptors: *const c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct DescTableCopy {
    source_table: u64,
    source_binding: u32,
    source_array_offset: u32,
    dest_table: u64,
    dest_binding: u32,
    dest_array_offset: u32,
    count: u32,
}

/// 与 `api::resource_desc` 相同大小的 48 字节原始缓冲（这里只创建 upload buffer）。
#[repr(C)]
#[derive(Clone, Copy)]
struct RawResourceDesc {
    ty: u32,
    _pad: u32,
    data: [u8; 24],
    heap: u32,
    usage: u32,
    flags: u32,
    _pad3: u32,
}

#[derive(Clone)]
struct PomTwin {
    base: String,
    replacement: Vec<u8>,
    original_len: u32,
}

struct PomTable {
    twins: Vec<PomTwin>,
    by_name: HashMap<String, usize>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SceneSource {
    None,
    Table { table: u64, binding: u32 },
    Root { buffer: u64, offset: u64, size: u64 },
}

struct LayoutMeta {
    extended: bool,
    pb8: u32,
    pb13: u32,
    /// 包含 `b8 space0` 常量缓冲范围的描述符表参数：`(layout_param, 表内 binding)`
    b8_table: Vec<(u32, u32)>,
    /// `b8 space0` 为根 CBV（push_descriptors）的参数下标
    b8_root: Vec<u32>,
}

struct LayoutRuntime {
    scene_table: u64,
    param_table: u64,
}

struct PomState {
    device: u64,
    param_buffer: u64,
    layouts: HashMap<u64, Arc<LayoutMeta>>,
    runtimes: HashMap<u64, LayoutRuntime>,
    pipelines: HashMap<u64, u64>,
    bound: HashMap<u64, u64>,
    scene_source: SceneSource,
    scene_applied: SceneSource,
    logged_ps: HashSet<u32>,
    unmatched_logs: u32,
    layout_logs: u32,
    init_logs: u32,
}

impl PomState {
    fn new() -> Self {
        Self {
            device: 0,
            param_buffer: 0,
            layouts: HashMap::new(),
            runtimes: HashMap::new(),
            pipelines: HashMap::new(),
            bound: HashMap::new(),
            scene_source: SceneSource::None,
            scene_applied: SceneSource::None,
            logged_ps: HashSet::new(),
            unmatched_logs: 0,
            layout_logs: 0,
            init_logs: 0,
        }
    }
}

static ENABLED: AtomicBool = AtomicBool::new(false);
static TABLE: OnceLock<PomTable> = OnceLock::new();
static STATE: OnceLock<Mutex<PomState>> = OnceLock::new();
static PARAMS: OnceLock<[f32; 8]> = OnceLock::new();

static TWIN_COUNT: AtomicU32 = AtomicU32::new(0);
static SELECTED_COUNT: AtomicU32 = AtomicU32::new(0);
static EXTENDED_LAYOUTS: AtomicU32 = AtomicU32::new(0);
static POM_PIPELINES: AtomicU32 = AtomicU32::new(0);
static DRAWS: AtomicU64 = AtomicU64::new(0);
static REPLACED_VARIANTS: AtomicU32 = AtomicU32::new(0);
static SCENE_KIND: AtomicU32 = AtomicU32::new(0); // 0=未捕获 1=描述符表 2=根CBV
static SCENE_CAPTURES: AtomicU64 = AtomicU64::new(0);
static SCENE_APPLIED: AtomicU64 = AtomicU64::new(0);
static SCENE_FAILS: AtomicU64 = AtomicU64::new(0);

thread_local! {
    /// create_pipeline 命中 POM 时记下 layout，供随后的 init_pipeline 关联 pipeline。
    static PENDING_LAYOUT: Cell<u64> = const { Cell::new(0) };
}

pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

fn state() -> &'static Mutex<PomState> {
    STATE.get_or_init(|| Mutex::new(PomState::new()))
}

fn lock_state() -> std::sync::MutexGuard<'static, PomState> {
    state().lock().unwrap_or_else(|e| e.into_inner())
}

fn rd_u32(data: &[u8], off: usize) -> u32 {
    let mut b = [0u8; 4];
    b.copy_from_slice(&data[off..off + 4]);
    u32::from_le_bytes(b)
}

fn rd_u64(data: &[u8], off: usize) -> u64 {
    let mut b = [0u8; 8];
    b.copy_from_slice(&data[off..off + 8]);
    u64::from_le_bytes(b)
}

fn wr_u32(data: &mut [u8], off: usize, v: u32) {
    data[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

fn wr_u64(data: &mut [u8], off: usize, v: u64) {
    data[off..off + 8].copy_from_slice(&v.to_le_bytes());
}

/// 解析 `er_pom_twins.bin`（ERPOMTW1 v2：16 字节头 + 400 × 32 字节记录）。
fn parse_pom_table(data: &[u8]) -> Vec<PomTwin> {
    let mut out = Vec::new();
    if data.len() < 16 || &data[0..8] != b"ERPOMTW1" {
        return out;
    }
    let version = rd_u32(data, 8);
    let count = rd_u32(data, 12) as usize;
    if version != 2 || count == 0 || count > 2048 || data.len() < 16 + count * 32 {
        return out;
    }
    for i in 0..count {
        let base = 16 + i * 32;
        let offset = rd_u32(data, base + 16) as usize;
        let repl_len = rd_u32(data, base + 20) as usize;
        let orig_len = rd_u32(data, base + 24);
        let Some(blob) = data.get(offset..offset + repl_len) else {
            continue;
        };
        if blob.len() < 32 || &blob[0..4] != b"DXBC" {
            continue;
        }
        let Some((ildn, _, _)) = twins::dxbc_info(blob) else {
            continue;
        };
        let name = twins::name_from_ildn(ildn.as_deref(), "");
        if name.is_empty() {
            continue;
        }
        out.push(PomTwin {
            base: name.to_ascii_lowercase(),
            replacement: blob.to_vec(),
            original_len: orig_len,
        });
    }
    out
}

/// 启动时调用（AddonInit）。只解析表与固定参数，不触碰 D3D12。
pub fn init(cfg: &Config) {
    let enabled = cfg.pom_enabled;
    ENABLED.store(enabled, Ordering::Relaxed);
    let params = [
        cfg.pom_depth,
        cfg.pom_anchor,
        cfg.pom_max_steps as f32,
        cfg.pom_min_steps as f32,
        cfg.pom_fade_start,
        cfg.pom_fade_end,
        cfg.pom_tex_w,
        cfg.pom_tex_h,
    ];
    let _ = PARAMS.set(params);
    let _ = STATE.set(Mutex::new(PomState::new()));

    if !enabled {
        logger::log("[ERRE] pom: disabled by ERRE.ini");
        return;
    }
    let twins = parse_pom_table(POM_BIN);
    TWIN_COUNT.store(twins.len() as u32, Ordering::Relaxed);

    let tokens: Option<Vec<String>> = cfg
        .pom_materials
        .as_ref()
        .map(|s| {
            s.split([',', ';'])
                .map(|x| x.trim().to_ascii_lowercase())
                .filter(|x| !x.is_empty())
                .collect::<Vec<_>>()
        })
        .filter(|v| !v.is_empty());

    let mut by_name = HashMap::new();
    for (i, t) in twins.iter().enumerate() {
        if let Some(tokens) = &tokens {
            if !tokens.iter().any(|k| t.base.contains(k.as_str())) {
                continue;
            }
        }
        by_name.insert(t.base.clone(), i);
    }
    let selected = by_name.len();
    SELECTED_COUNT.store(selected as u32, Ordering::Relaxed);
    let _ = TABLE.set(PomTable { twins, by_name });
    logger::log(&format!(
        "[ERRE] pom: loaded twins={} selected={} depth={:.4} anchor={:.3} steps={}/{} fade={:.1}/{:.1} tex={:.0}x{:.0}",
        TWIN_COUNT.load(Ordering::Relaxed),
        selected,
        cfg.pom_depth,
        cfg.pom_anchor,
        cfg.pom_max_steps,
        cfg.pom_min_steps,
        cfg.pom_fade_start,
        cfg.pom_fade_end,
        cfg.pom_tex_w,
        cfg.pom_tex_h
    ));
}

// ---------------- 根签名（pipeline layout）分析 ----------------

const RANGE_STRIDE_PLAIN: usize = 28;
const RANGE_STRIDE_FLAGS: usize = 40;

fn for_each_range(param: &LayoutParam, mut f: impl FnMut(u32, u32, u32, u32, u32)) {
    match param.ty {
        // descriptor_table / descriptor_table_with_flags
        0 | 3 | 4 | 5 => {
            let count = rd_u32(&param.data, 0) as usize;
            let ptr = rd_u64(&param.data, 8) as *const u8;
            if ptr.is_null() || count == 0 || count > 128 {
                return;
            }
            let stride = if param.ty == 4 || param.ty == 5 {
                RANGE_STRIDE_FLAGS
            } else {
                RANGE_STRIDE_PLAIN
            };
            for i in 0..count {
                let p = unsafe { ptr.add(i * stride) };
                let bytes = unsafe { std::slice::from_raw_parts(p, 28) };
                f(
                    rd_u32(bytes, 0),
                    rd_u32(bytes, 4),
                    rd_u32(bytes, 8),
                    rd_u32(bytes, 12),
                    rd_u32(bytes, 24),
                );
            }
        }
        // push_descriptors（根 CBV/SRV/UAV，单个 descriptor_range 内联在 union 起始处）
        2 => {
            let bytes = &param.data[0..28];
            f(
                rd_u32(bytes, 0),
                rd_u32(bytes, 4),
                rd_u32(bytes, 8),
                rd_u32(bytes, 12),
                rd_u32(bytes, 24),
            );
        }
        _ => {}
    }
}

fn is_our_added_param(param: &LayoutParam, reg: u32) -> bool {
    if param.ty != 0 {
        return false;
    }
    let count = rd_u32(&param.data, 0);
    let ptr = rd_u64(&param.data, 8) as *const u8;
    if count != 1 || ptr.is_null() {
        return false;
    }
    let bytes = unsafe { std::slice::from_raw_parts(ptr, 28) };
    rd_u32(bytes, 0) == 0
        && rd_u32(bytes, 4) == reg
        && rd_u32(bytes, 8) == 1
        && rd_u32(bytes, 12) == 1
        && rd_u32(bytes, 24) == DESC_TYPE_CONSTANT_BUFFER
}

struct LayoutScan {
    cb_hits: u32,
    has_srv: bool,
    has_sampler: bool,
    already_extended: bool,
}

fn scan_layout(params: &[LayoutParam]) -> LayoutScan {
    let mut cb_mask: u64 = 0;
    let mut has_srv = false;
    let mut has_sampler = false;
    for p in params {
        for_each_range(p, |_binding, reg, space, count, ty| {
            if ty == DESC_TYPE_CONSTANT_BUFFER && space == 0 {
                let n = if count == u32::MAX { 16 } else { count.min(16) };
                for k in 0..n {
                    let r = reg.saturating_add(k);
                    if r < 64 {
                        cb_mask |= 1u64 << r;
                    }
                }
            } else if ty == 2 {
                has_srv = true;
            } else if ty == 0 {
                has_sampler = true;
            }
        });
    }
    let wanted = (1u64 << 1) | (1u64 << 2) | (1u64 << 3) | (1u64 << 4);
    let cb_hits = (cb_mask & wanted).count_ones();
    let n = params.len();
    let already_extended = n >= 2
        && is_our_added_param(&params[n - 2], 8)
        && is_our_added_param(&params[n - 1], 13);
    LayoutScan {
        cb_hits,
        has_srv,
        has_sampler,
        already_extended,
    }
}

fn make_table_param(reg: u32) -> LayoutParam {
    let range = Box::leak(Box::new(DescriptorRange {
        binding: 0,
        dx_register_index: reg,
        dx_register_space: 1,
        count: 1,
        visibility: SHADER_STAGE_PIXEL,
        array_size: 1,
        ty: DESC_TYPE_CONSTANT_BUFFER,
    }));
    let mut data = [0u8; 32];
    wr_u32(&mut data, 0, 1); // descriptor_table.count
    wr_u64(&mut data, 8, range as *const DescriptorRange as u64); // descriptor_table.ranges
    LayoutParam {
        ty: 0,
        _pad: 0,
        data,
    }
}

unsafe extern "system" fn on_create_pipeline_layout(
    _device: *mut c_void,
    param_count: *mut u32,
    params: *mut *mut LayoutParam,
) -> bool {
    if !enabled() || param_count.is_null() || params.is_null() {
        return false;
    }
    let n = *param_count as usize;
    let arr = *params;
    if n == 0 || n > 128 || arr.is_null() {
        return false;
    }
    let slice = std::slice::from_raw_parts(arr, n);
    let scan = scan_layout(slice);
    let extend = scan.cb_hits >= 3 && (scan.has_srv || scan.has_sampler) && !scan.already_extended;

    {
        let mut g = lock_state();
        if g.layout_logs < 24 {
            g.layout_logs += 1;
            let msg = format!(
                "[ERRE] pom layout: params={} cb_hits={} srv={} sampler={} ext={} -> {}",
                n,
                scan.cb_hits,
                scan.has_srv,
                scan.has_sampler,
                scan.already_extended,
                if extend { "EXTEND" } else { "keep" }
            );
            drop(g);
            logger::log(&msg);
        }
    }
    if !extend {
        return false;
    }

    let mut new_params: Vec<LayoutParam> = Vec::with_capacity(n + 2);
    new_params.extend_from_slice(slice);
    new_params.push(make_table_param(8));
    new_params.push(make_table_param(13));
    let leaked: &'static mut [LayoutParam] = Box::leak(new_params.into_boxed_slice());
    *param_count = (n + 2) as u32;
    *params = leaked.as_mut_ptr();
    EXTENDED_LAYOUTS.fetch_add(1, Ordering::Relaxed);
    logger::log(&format!(
        "[ERRE] pom: extended root signature (params {} -> {}), added b8/b13 space1 CBV tables",
        n,
        n + 2
    ));
    true
}

fn build_layout_meta(n: u32, params: *const LayoutParam) -> Option<Arc<LayoutMeta>> {
    if params.is_null() || n == 0 || n > 256 {
        return None;
    }
    let slice = unsafe { std::slice::from_raw_parts(params, n as usize) };
    let extended = n >= 2
        && is_our_added_param(&slice[n as usize - 2], 8)
        && is_our_added_param(&slice[n as usize - 1], 13);
    let mut b8_table = Vec::new();
    let mut b8_root = Vec::new();
    for (i, p) in slice.iter().enumerate() {
        if p.ty == 2 {
            let bytes = &p.data[0..28];
            if rd_u32(bytes, 24) == DESC_TYPE_CONSTANT_BUFFER
                && rd_u32(bytes, 4) == 8
                && rd_u32(bytes, 8) == 0
                && rd_u32(bytes, 12) >= 1
            {
                b8_root.push(i as u32);
            }
        } else {
            for_each_range(p, |binding, reg, space, count, ty| {
                if ty == DESC_TYPE_CONSTANT_BUFFER && space == 0 && reg == 8 && count >= 1 {
                    b8_table.push((i as u32, binding));
                }
            });
        }
    }
    Some(Arc::new(LayoutMeta {
        extended,
        pb8: if extended { n - 2 } else { 0 },
        pb13: if extended { n - 1 } else { 0 },
        b8_table,
        b8_root,
    }))
}

unsafe extern "system" fn on_init_pipeline_layout(
    device: *mut c_void,
    param_count: u32,
    params: *const LayoutParam,
    layout: u64,
) {
    if !enabled() || layout == 0 {
        return;
    }
    {
        let mut g = lock_state();
        if g.init_logs < 40 {
            g.init_logs += 1;
            drop(g);
            logger::log(&format!(
                "[ERRE] pom init_enter: params={} layout=0x{:x} device=0x{:x}",
                param_count, layout, device as u64
            ));
        }
    }
    let Some(meta) = build_layout_meta(param_count, params) else {
        logger::log("[ERRE] pom init_layout: build meta failed");
        return;
    };
    let extended = meta.extended;
    let pb8 = meta.pb8;
    let pb13 = meta.pb13;
    {
        let mut g = lock_state();
        g.device = device as u64;
        if g.layouts.len() < 8192 {
            g.layouts.insert(layout, meta);
        }
        drop(g);
        logger::log(&format!(
            "[ERRE] pom init_layout: params={} extended={} layout=0x{:x}",
            param_count, extended, layout
        ));
    }
    if extended {
        unsafe {
            ensure_layout_tables(device, layout, pb8, pb13);
        }
    }
}

unsafe extern "system" fn on_destroy_pipeline_layout(
    _device: *mut c_void,
    layout: u64,
) {
    if !enabled() {
        return;
    }
    let mut g = lock_state();
    g.layouts.remove(&layout);
    g.runtimes.remove(&layout);
}

unsafe extern "system" fn on_init_pipeline(
    _device: *mut c_void,
    layout: u64,
    _subobject_count: u32,
    _subobjects: *const PipelineSubobject,
    pipeline: u64,
) {
    if !enabled() || pipeline == 0 {
        return;
    }
    let pending = PENDING_LAYOUT.with(|p| p.replace(0));
    if pending != 0 && pending == layout {
        let mut g = lock_state();
        g.pipelines.insert(pipeline, layout);
        let n = g.pipelines.len() as u32;
        drop(g);
        POM_PIPELINES.store(n, Ordering::Relaxed);
    }
}

unsafe extern "system" fn on_destroy_pipeline(
    _device: *mut c_void,
    pipeline: u64,
) {
    if !enabled() || pipeline == 0 {
        return;
    }
    let mut g = lock_state();
    g.pipelines.remove(&pipeline);
    g.bound.retain(|_, v| *v != pipeline);
    POM_PIPELINES.store(g.pipelines.len() as u32, Ordering::Relaxed);
}

unsafe extern "system" fn on_init_device(device: *mut c_void) {
    if !enabled() || device.is_null() {
        return;
    }
    let mut g = lock_state();
    g.device = device as u64;
}

unsafe extern "system" fn on_bind_pipeline(
    cmd_list: *mut c_void,
    _stages: u32,
    pipeline: u64,
) {
    if !enabled() || cmd_list.is_null() {
        return;
    }
    let key = cmd_list as u64;
    let mut g = lock_state();
    if g.pipelines.is_empty() {
        return;
    }
    if pipeline == 0 {
        g.bound.remove(&key);
    } else {
        g.bound.insert(key, pipeline);
    }
}

unsafe extern "system" fn on_bind_descriptor_tables(
    _cmd_list: *mut c_void,
    _stages: u32,
    layout: u64,
    first: u32,
    count: u32,
    tables: *const u64,
    _dynamic_offset_count: u32,
    _dynamic_offsets: *const u32,
) {
    if !enabled() || count == 0 || tables.is_null() {
        return;
    }
    let found = {
        let g = lock_state();
        let Some(meta) = g.layouts.get(&layout).cloned() else {
            return;
        };
        if meta.b8_table.is_empty() {
            return;
        }
        let mut found: Option<SceneSource> = None;
        for &(param_idx, binding) in &meta.b8_table {
            if param_idx >= first && param_idx < first.saturating_add(count) {
                let table = tables
                    .add((param_idx - first) as usize)
                    .read_unaligned();
                if table != 0 {
                    found = Some(SceneSource::Table { table, binding });
                    break;
                }
            }
        }
        found
    };
    if let Some(src) = found {
        let mut g = lock_state();
        if g.scene_source != src {
            g.scene_source = src;
            SCENE_KIND.store(1, Ordering::Relaxed);
            SCENE_CAPTURES.fetch_add(1, Ordering::Relaxed);
        }
    }
}

unsafe extern "system" fn on_push_descriptors(
    _cmd_list: *mut c_void,
    _stages: u32,
    layout: u64,
    layout_param: u32,
    update: *const DescTableUpdate,
) {
    if !enabled() || update.is_null() {
        return;
    }
    let u = &*update;
    if u.ty != DESC_TYPE_CONSTANT_BUFFER || u.count < 1 || u.descriptors.is_null() {
        return;
    }
    let is_b8 = {
        let g = lock_state();
        match g.layouts.get(&layout) {
            Some(meta) => meta.b8_root.contains(&layout_param),
            None => return,
        }
    };
    if !is_b8 {
        return;
    }
    let br = (u.descriptors as *const BufferRange).read_unaligned();
    let src = SceneSource::Root {
        buffer: br.buffer,
        offset: br.offset,
        size: br.size,
    };
    let mut g = lock_state();
    if g.scene_source != src {
        g.scene_source = src;
        SCENE_KIND.store(2, Ordering::Relaxed);
        SCENE_CAPTURES.fetch_add(1, Ordering::Relaxed);
    }
}


// ---------------- ReShade API 虚表调用 ----------------

unsafe fn vtable_fn<F: Copy>(obj: *mut c_void, index: usize) -> F {
    debug_assert_eq!(std::mem::size_of::<F>(), std::mem::size_of::<*const c_void>());
    let vtable = *(obj as *const *const *const c_void);
    let entry = *vtable.add(index);
    std::mem::transmute_copy::<*const c_void, F>(&entry)
}

type CreateResourceFn = unsafe extern "system" fn(
    *mut c_void,
    *const RawResourceDesc,
    *const c_void,
    u32,
    *mut u64,
    *mut *mut c_void,
) -> bool;
type DestroyResourceFn = unsafe extern "system" fn(*mut c_void, u64);
type MapBufferFn =
    unsafe extern "system" fn(*mut c_void, u64, u64, u64, u32, *mut *mut c_void) -> bool;
type UnmapBufferFn = unsafe extern "system" fn(*mut c_void, u64);
type AllocateTablesFn =
    unsafe extern "system" fn(*mut c_void, u32, u64, u32, *mut u64) -> bool;
type CopyTablesFn = unsafe extern "system" fn(*mut c_void, u32, *const DescTableCopy);
type UpdateTablesFn =
    unsafe extern "system" fn(*mut c_void, u32, *const DescTableUpdate);
type BindTablesFn = unsafe extern "system" fn(
    *mut c_void,
    u32,
    u64,
    u32,
    u32,
    *const u64,
);

unsafe fn create_param_buffer(device: *mut c_void) -> u64 {
    let params = PARAMS.get().copied().unwrap_or([0.0; 8]);
    let mut desc = RawResourceDesc {
        ty: FORMAT_RESOURCE_TYPE_BUFFER,
        _pad: 0,
        data: [0u8; 24],
        heap: MEMORY_HEAP_UPLOAD,
        usage: USAGE_CONSTANT_BUFFER,
        flags: 0,
        _pad3: 0,
    };
    wr_u64(&mut desc.data, 0, 32);
    wr_u32(&mut desc.data, 8, 0);
    let mut out = 0u64;
    // upload 堆资源创建时必须处于 GENERIC_READ，因此初始状态传 cpu_access（不传 initial_data），
    // 创建后再映射写入 32 字节固定参数。
    let f: CreateResourceFn = vtable_fn(device, DEV_VT_CREATE_RESOURCE);
    let ok = f(
        device,
        &desc,
        std::ptr::null(),
        USAGE_CPU_ACCESS,
        &mut out,
        std::ptr::null_mut(),
    );
    if !ok || out == 0 {
        return 0;
    }
    let map: MapBufferFn = vtable_fn(device, DEV_VT_MAP_BUFFER_REGION);
    let unmap: UnmapBufferFn = vtable_fn(device, DEV_VT_UNMAP_BUFFER_REGION);
    let mut ptr: *mut c_void = std::ptr::null_mut();
    if !map(device, out, 0, 32, MAP_ACCESS_WRITE_ONLY, &mut ptr) || ptr.is_null() {
        let destroy: DestroyResourceFn = vtable_fn(device, DEV_VT_DESTROY_RESOURCE);
        destroy(device, out);
        return 0;
    }
    std::ptr::copy_nonoverlapping(params.as_ptr() as *const u8, ptr as *mut u8, 32);
    unmap(device, out);
    out
}

unsafe fn alloc_table(device: *mut c_void, layout: u64, param: u32, out: &mut u64) -> bool {
    let f: AllocateTablesFn = vtable_fn(device, DEV_VT_ALLOCATE_DESCRIPTOR_TABLES);
    let ok = f(device, 1, layout, param, out);
    ok && *out != 0
}

unsafe fn update_table_buffer(
    device: *mut c_void,
    table: u64,
    binding: u32,
    range: &BufferRange,
) -> bool {
    if device.is_null() || table == 0 {
        return false;
    }
    let upd = DescTableUpdate {
        table,
        binding,
        array_offset: 0,
        count: 1,
        ty: DESC_TYPE_CONSTANT_BUFFER,
        descriptors: range as *const BufferRange as *const c_void,
    };
    let f: UpdateTablesFn = vtable_fn(device, DEV_VT_UPDATE_DESCRIPTOR_TABLES);
    f(device, 1, &upd);
    true
}

unsafe fn copy_table_descriptor(
    device: *mut c_void,
    source_table: u64,
    source_binding: u32,
    dest_table: u64,
) -> bool {
    if device.is_null() || source_table == 0 || dest_table == 0 {
        return false;
    }
    let cp = DescTableCopy {
        source_table,
        source_binding,
        source_array_offset: 0,
        dest_table,
        dest_binding: 0,
        dest_array_offset: 0,
        count: 1,
    };
    let f: CopyTablesFn = vtable_fn(device, DEV_VT_COPY_DESCRIPTOR_TABLES);
    f(device, 1, &cp);
    true
}

unsafe fn ensure_layout_tables(device: *mut c_void, layout: u64, pb8: u32, pb13: u32) {
    if device.is_null() {
        return;
    }
    {
        let g = lock_state();
        if g.runtimes.contains_key(&layout) {
            return;
        }
    }
    let mut param_buf = {
        let g = lock_state();
        g.param_buffer
    };
    if param_buf == 0 {
        logger::log(&format!(
            "[ERRE] pom: creating cbParam upload buffer (device=0x{:x})",
            device as u64
        ));
        let created = create_param_buffer(device);
        if created == 0 {
            logger::log("[ERRE] pom: create cbParam upload buffer failed");
            return;
        }
        logger::log(&format!(
            "[ERRE] pom: cbParam upload buffer created=0x{:x}",
            created
        ));
        let mut g = lock_state();
        if g.param_buffer == 0 {
            g.param_buffer = created;
        }
        param_buf = g.param_buffer;
    }

    logger::log(&format!(
        "[ERRE] pom: allocating tables layout=0x{:x} pb8={} pb13={}",
        layout, pb8, pb13
    ));
    let mut scene_table = 0u64;
    let mut param_table = 0u64;
    if !alloc_table(device, layout, pb8, &mut scene_table)
        || !alloc_table(device, layout, pb13, &mut param_table)
    {
        logger::log(&format!(
            "[ERRE] pom: allocate descriptor tables failed (scene=0x{:x} param=0x{:x})",
            scene_table, param_table
        ));
        return;
    }
    logger::log(&format!(
        "[ERRE] pom: tables allocated scene=0x{:x} param=0x{:x}",
        scene_table, param_table
    ));
    // cbScene 表先写空描述符（读取为零，POM 自动禁用），cbParam 表写固定参数。
    let null_range = BufferRange::default();
    update_table_buffer(device, scene_table, 0, &null_range);
    let param_range = BufferRange {
        buffer: param_buf,
        offset: 0,
        size: 32,
    };
    let ok_param = update_table_buffer(device, param_table, 0, &param_range);

    {
        let mut g = lock_state();
        g.runtimes.insert(
            layout,
            LayoutRuntime {
                scene_table,
                param_table,
            },
        );
    }
    logger::log(&format!(
        "[ERRE] pom: tables ready layout=0x{:x} scene_table=0x{:x} param_table=0x{:x} param_buf=0x{:x} param_ok={}",
        layout, scene_table, param_table, param_buf, ok_param
    ));
}

/// 把捕获到的游戏 b8 场景常量描述符写入本 layout 的 scene table。
unsafe fn apply_scene(device: u64, src: SceneSource, scene_table: u64) -> bool {
    let ok = match src {
        SceneSource::Table { table, binding } => {
            copy_table_descriptor(device as *mut c_void, table, binding, scene_table)
        }
        SceneSource::Root {
            buffer,
            offset,
            size,
        } => update_table_buffer(
            device as *mut c_void,
            scene_table,
            0,
            &BufferRange {
                buffer,
                offset,
                size,
            },
        ),
        SceneSource::None => false,
    };
    if ok {
        SCENE_APPLIED.fetch_add(1, Ordering::Relaxed);
    } else {
        SCENE_FAILS.fetch_add(1, Ordering::Relaxed);
    }
    ok
}

unsafe fn on_draw(cmd_list: *mut c_void) {
    if !enabled() || cmd_list.is_null() {
        return;
    }
    let mut refresh: Option<(u64, SceneSource, u64)> = None;
    let bind: (u64, u32, u64, u64);
    {
        let mut g = lock_state();
        let Some(&pipeline) = g.bound.get(&(cmd_list as u64)) else {
            return;
        };
        let Some(&layout) = g.pipelines.get(&pipeline) else {
            return;
        };
        let Some(rt) = g.runtimes.get(&layout) else {
            return;
        };
        let (scene_table, param_table) = (rt.scene_table, rt.param_table);
        let Some(meta) = g.layouts.get(&layout).cloned() else {
            return;
        };
        if scene_table == 0 || param_table == 0 {
            return;
        }
        DRAWS.fetch_add(1, Ordering::Relaxed);
        let src = g.scene_source;
        if !matches!(src, SceneSource::None) {
            if src != g.scene_applied {
                g.scene_applied = src;
            }
            // 场景描述符可能每帧被游戏改写（同一句柄指向环缓冲不同偏移），
            // 每次 POM 绘制前都重新同步一次（单个描述符拷贝，开销可忽略）。
            refresh = Some((g.device, src, scene_table));
        }
        bind = (layout, meta.pb8, scene_table, param_table);
    }
    if let Some((device, src, scene_table)) = refresh {
        apply_scene(device, src, scene_table);
    }
    let (layout, pb8, scene_table, param_table) = bind;
    let tables = [scene_table, param_table];
    let f: BindTablesFn = unsafe { vtable_fn(cmd_list, CMD_VT_BIND_DESCRIPTOR_TABLES) };
    unsafe {
        f(
            cmd_list,
            SHADER_STAGE_PIXEL,
            layout,
            pb8,
            2,
            tables.as_ptr(),
        );
    }
}

unsafe extern "system" fn on_draw_event(
    cmd_list: *mut c_void,
    _vertex_count: u32,
    _instance_count: u32,
    _first_vertex: u32,
    _first_instance: u32,
) -> bool {
    unsafe {
        on_draw(cmd_list);
    }
    false
}

unsafe extern "system" fn on_draw_indexed_event(
    cmd_list: *mut c_void,
    _index_count: u32,
    _instance_count: u32,
    _first_index: i32,
    _vertex_offset: i32,
    _first_instance: u32,
) -> bool {
    unsafe {
        on_draw(cmd_list);
    }
    false
}

// ---------------- PSO 像素着色器替换 ----------------

fn pixel_shader_desc(
    subobject_count: u32,
    subobjects: *const PipelineSubobject,
) -> Option<*mut crate::reshade::ShaderDesc> {
    if subobjects.is_null() {
        return None;
    }
    for i in 0..subobject_count as usize {
        let obj = unsafe { &*subobjects.add(i) };
        if obj.ty == crate::reshade::PIPELINE_SUBOBJECT_PIXEL_SHADER
            && obj.count >= 1
            && !obj.data.is_null()
        {
            return Some(obj.data as *mut crate::reshade::ShaderDesc);
        }
    }
    None
}

/// 在 `on_create_pipeline` 中调用：若匹配固定材质 POM twin，则替换 PS。
/// 返回 true 表示已修改 `shader_desc`。
pub unsafe fn try_replace(
    layout: u64,
    subobject_count: u32,
    subobjects: *const PipelineSubobject,
) -> bool {
    if !enabled() {
        return false;
    }
    let Some(table) = TABLE.get() else {
        return false;
    };
    let Some(desc_ptr) = pixel_shader_desc(subobject_count, subobjects) else {
        return false;
    };
    let desc = &mut *desc_ptr;
    if desc.code.is_null() || desc.code_size < 32 || desc.code_size > 4 * 1024 * 1024 {
        return false;
    }
    {
        let g = lock_state();
        let Some(meta) = g.layouts.get(&layout) else {
            return false;
        };
        if !meta.extended || !g.runtimes.contains_key(&layout) {
            return false;
        }
    }
    let ps = std::slice::from_raw_parts(desc.code, desc.code_size);
    let Some((ildn, _, _)) = twins::dxbc_info(ps) else {
        return false;
    };
    let base = twins::name_from_ildn(ildn.as_deref(), "");
    if base.is_empty() {
        return false;
    }
    let key = base.to_ascii_lowercase();
    let Some(&idx) = table.by_name.get(&key) else {
        // 诊断：原版 G-buffer PS 长度集中在 512 字节附近，未命中时记录前 40 个名字。
        let maybe_gbuf =
            key.contains("gbuf") || (ps.len() >= 450 && ps.len() <= 640);
        if maybe_gbuf {
            let mut g = lock_state();
            if g.unmatched_logs < 40 {
                g.unmatched_logs += 1;
                drop(g);
                logger::log(&format!(
                    "[ERRE] pom unmatched PS name='{}' len={} (twin table has {} names)",
                    base,
                    ps.len(),
                    table.by_name.len()
                ));
            }
        }
        return false;
    };
    let twin = &table.twins[idx];
    desc.code = twin.replacement.as_ptr();
    desc.code_size = twin.replacement.len();
    PENDING_LAYOUT.with(|p| p.set(layout));

    let mut g = lock_state();
    if g.logged_ps.insert(idx as u32) {
        let n = g.logged_ps.len() as u32;
        drop(g);
        REPLACED_VARIANTS.store(n, Ordering::Relaxed);
        logger::log(&format!(
            "[ERRE] pom replaced PS {} (orig_len={} -> {} bytes)",
            twin.base,
            twin.original_len,
            twin.replacement.len()
        ));
    }
    true
}

/// 每次 create_pipeline 开始时调用，清除上一次可能残留的状态。
pub fn clear_pending() {
    PENDING_LAYOUT.with(|p| p.set(0));
}

/// UI 统计摘要（一行中文），读取全部为原子变量，不会与渲染线程互斥锁冲突。
pub fn status_line() -> String {
    if !enabled() {
        return "POM：已在启动配置中关闭（需重启生效）".to_string();
    }
    let kind = match SCENE_KIND.load(Ordering::Relaxed) {
        1 => "描述符表",
        2 => "根 CBV",
        _ => "未捕获",
    };
    format!(
        "POM：变体 {} / {}，已扩展根签名 {}，POM 管线 {}，绘制 {} 次；场景来源：{}（捕获 {} / 应用 {} / 失败 {}）",
        REPLACED_VARIANTS.load(Ordering::Relaxed),
        SELECTED_COUNT.load(Ordering::Relaxed),
        EXTENDED_LAYOUTS.load(Ordering::Relaxed),
        POM_PIPELINES.load(Ordering::Relaxed),
        DRAWS.load(Ordering::Relaxed),
        kind,
        SCENE_CAPTURES.load(Ordering::Relaxed),
        SCENE_APPLIED.load(Ordering::Relaxed),
        SCENE_FAILS.load(Ordering::Relaxed)
    )
}

pub fn register_events(addon: *mut c_void) {
    let events: [(u32, *mut c_void); 11] = [
        (EVENT_INIT_DEVICE, on_init_device as *mut c_void),
        (
            EVENT_CREATE_PIPELINE_LAYOUT,
            on_create_pipeline_layout as *mut c_void,
        ),
        (
            EVENT_INIT_PIPELINE_LAYOUT,
            on_init_pipeline_layout as *mut c_void,
        ),
        (
            EVENT_DESTROY_PIPELINE_LAYOUT,
            on_destroy_pipeline_layout as *mut c_void,
        ),
        (EVENT_INIT_PIPELINE, on_init_pipeline as *mut c_void),
        (EVENT_DESTROY_PIPELINE, on_destroy_pipeline as *mut c_void),
        (EVENT_BIND_PIPELINE, on_bind_pipeline as *mut c_void),
        (EVENT_PUSH_DESCRIPTORS, on_push_descriptors as *mut c_void),
        (
            EVENT_BIND_DESCRIPTOR_TABLES,
            on_bind_descriptor_tables as *mut c_void,
        ),
        (EVENT_DRAW, on_draw_event as *mut c_void),
        (EVENT_DRAW_INDEXED, on_draw_indexed_event as *mut c_void),
    ];
    for (ev, cb) in events {
        crate::reshade::register_event(addon, ev, cb);
    }
}

pub fn unregister_events(addon: *mut c_void) {
    let events: [(u32, *mut c_void); 11] = [
        (EVENT_INIT_DEVICE, on_init_device as *mut c_void),
        (
            EVENT_CREATE_PIPELINE_LAYOUT,
            on_create_pipeline_layout as *mut c_void,
        ),
        (
            EVENT_INIT_PIPELINE_LAYOUT,
            on_init_pipeline_layout as *mut c_void,
        ),
        (
            EVENT_DESTROY_PIPELINE_LAYOUT,
            on_destroy_pipeline_layout as *mut c_void,
        ),
        (EVENT_INIT_PIPELINE, on_init_pipeline as *mut c_void),
        (EVENT_DESTROY_PIPELINE, on_destroy_pipeline as *mut c_void),
        (EVENT_BIND_PIPELINE, on_bind_pipeline as *mut c_void),
        (EVENT_PUSH_DESCRIPTORS, on_push_descriptors as *mut c_void),
        (
            EVENT_BIND_DESCRIPTOR_TABLES,
            on_bind_descriptor_tables as *mut c_void,
        ),
        (EVENT_DRAW, on_draw_event as *mut c_void),
        (EVENT_DRAW_INDEXED, on_draw_indexed_event as *mut c_void),
    ];
    for (ev, cb) in events {
        crate::reshade::unregister_event(addon, ev, cb);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_400_pom_twins_with_unique_names() {
        let twins = parse_pom_table(POM_BIN);
        assert_eq!(twins.len(), 400, "POM twin 表应解析出 400 条");
        let mut names = HashSet::new();
        for t in &twins {
            assert!(&t.replacement[0..4] == b"DXBC");
            assert!(t.base.contains("gbuf"), "name={}", t.base);
            assert!(names.insert(t.base.clone()), "duplicate base {}", t.base);
            assert!(t.original_len >= 400 && t.original_len <= 700);
        }
    }

    #[test]
    fn layout_scan_detects_material_root_signature() {
        // 模拟材质根签名：root CBV b1/b2/b3/b4 + 一个 SRV 描述符表
        let root_cbv = |reg: u32| -> LayoutParam {
            let mut data = [0u8; 32];
            wr_u32(&mut data, 0, 0); // binding
            wr_u32(&mut data, 4, reg);
            wr_u32(&mut data, 8, 0);
            wr_u32(&mut data, 12, 1);
            wr_u32(&mut data, 24, DESC_TYPE_CONSTANT_BUFFER);
            LayoutParam {
                ty: 2,
                _pad: 0,
                data,
            }
        };
        let srv = {
            let mut data = [0u8; 32];
            wr_u32(&mut data, 0, 0);
            wr_u32(&mut data, 4, 0);
            wr_u32(&mut data, 8, 0);
            wr_u32(&mut data, 12, 8);
            wr_u32(&mut data, 24, 2); // shader_resource_view
            LayoutParam {
                ty: 2,
                _pad: 0,
                data,
            }
        };
        let params = [root_cbv(1), root_cbv(2), root_cbv(3), root_cbv(4), srv];
        let scan = scan_layout(&params);
        assert_eq!(scan.cb_hits, 4);
        assert!(scan.has_srv);
        assert!(!scan.already_extended);

        let mut extended = params.to_vec();
        extended.push(make_table_param(8));
        extended.push(make_table_param(13));
        let scan2 = scan_layout(&extended);
        assert!(scan2.already_extended);
    }

    #[test]
    fn make_table_param_has_expected_union_layout() {
        let p = make_table_param(8);
        assert_eq!(p.ty, 0);
        assert_eq!(rd_u32(&p.data, 0), 1);
        let ptr = rd_u64(&p.data, 8) as *const u8;
        assert!(!ptr.is_null());
        let bytes = unsafe { std::slice::from_raw_parts(ptr, 28) };
        assert_eq!(rd_u32(bytes, 0), 0);
        assert_eq!(rd_u32(bytes, 4), 8);
        assert_eq!(rd_u32(bytes, 8), 1);
        assert_eq!(rd_u32(bytes, 12), 1);
        assert_eq!(rd_u32(bytes, 16), SHADER_STAGE_PIXEL);
        assert_eq!(rd_u32(bytes, 20), 1);
        assert_eq!(rd_u32(bytes, 24), DESC_TYPE_CONSTANT_BUFFER);
    }

    #[test]
    fn abi_sizes_match_reshade() {
        assert_eq!(std::mem::size_of::<LayoutParam>(), 40);
        assert_eq!(std::mem::size_of::<DescriptorRange>(), 28);
        assert_eq!(std::mem::size_of::<BufferRange>(), 24);
        assert_eq!(std::mem::size_of::<DescTableUpdate>(), 32);
        assert_eq!(std::mem::size_of::<DescTableCopy>(), 40);
        assert_eq!(std::mem::size_of::<RawResourceDesc>(), 48);
    }
}
