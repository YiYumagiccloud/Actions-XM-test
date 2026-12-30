#![allow(dead_code)]
//! ABI 精确的 ReShade Dear ImGui 函数表绑定。
//!
//! 索引从 crosire/reshade 各版本 `source/imgui_function_table_XXXXX.hpp`
//! 的结构声明逐项计算得出；ReShade 6.8.x 与 6.9.x 使用的 ImGui 版本不同，
//! 因此按「新 → 旧」依次向 `ReShadeGetImGuiFunctionTable` 探测，
//! 命中第一个受支持的版本后使用与之对应的槽位表，避免跨版本错位调用。

use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

/// 按新到旧探测的函数表版本；与 ReShade `imgui_function_table.cpp` 的分发列表一致。
pub const VERSIONS: &[u32] = &[
    19310, 19250, 19222, 19191, 19180, 19040, 19000, 18971, 18600,
];

static BOUND_VERSION: AtomicU32 = AtomicU32::new(0);

#[derive(Clone, Copy)]
struct Indices {
    separator: usize,
    same_line: usize,
    spacing: usize,
    text_unformatted: usize,
    button: usize,
    checkbox: usize,
    combo: usize,
    slider_int: usize,
    collapsing_header: usize,
    end_tooltip: usize,
    /// ImGui 1.86 尚无 BeginItemTooltip。
    begin_item_tooltip: Option<usize>,
    begin_disabled: usize,
    end_disabled: usize,
    is_item_hovered: usize,
}

const fn idx(
    separator: usize,
    same_line: usize,
    spacing: usize,
    text_unformatted: usize,
    button: usize,
    checkbox: usize,
    combo: usize,
    slider_int: usize,
    collapsing_header: usize,
    end_tooltip: usize,
    begin_item_tooltip: Option<usize>,
    begin_disabled: usize,
    end_disabled: usize,
    is_item_hovered: usize,
) -> Indices {
    Indices {
        separator,
        same_line,
        spacing,
        text_unformatted,
        button,
        checkbox,
        combo,
        slider_int,
        collapsing_header,
        end_tooltip,
        begin_item_tooltip,
        begin_disabled,
        end_disabled,
        is_item_hovered,
    }
}

fn indices_for(version: u32) -> Option<Indices> {
    Some(match version {
        // ReShade 6.9.x (ImGui 1.93.10)
        19310 => idx(80, 81, 83, 103, 111, 115, 129, 149, 187, 219, Some(221), 279, 280, 287),
        // ReShade 6.9.0 / 6.8.1
        19250 => idx(80, 81, 83, 103, 111, 115, 129, 149, 188, 219, Some(221), 279, 280, 287),
        // ReShade 6.8.0 (ImGui 1.92.22)
        19222 | 19220 => idx(80, 81, 83, 103, 111, 115, 129, 149, 188, 219, Some(221), 279, 280, 287),
        19191 | 19190 => idx(80, 81, 83, 103, 111, 115, 129, 149, 188, 219, Some(221), 279, 280, 287),
        19180 => idx(80, 81, 83, 103, 111, 115, 128, 148, 187, 218, Some(220), 278, 279, 286),
        19040 | 19000 => idx(83, 84, 86, 105, 113, 117, 128, 148, 187, 213, Some(215), 272, 273, 279),
        18971 => idx(74, 75, 77, 105, 113, 117, 128, 148, 187, 213, Some(215), 271, 272, 278),
        18600 => idx(73, 74, 76, 104, 111, 117, 126, 146, 185, 211, None, 267, 268, 273),
        _ => return None,
    })
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ImVec2 {
    pub x: f32,
    pub y: f32,
}

type TextUnformattedFn = extern "system" fn(*const c_char, *const c_char);
type SeparatorFn = extern "system" fn();
type SpacingFn = extern "system" fn();
type SameLineFn = extern "system" fn(f32, f32);
type CheckboxFn = extern "system" fn(*const c_char, *mut bool) -> bool;
type SliderIntFn = extern "system" fn(*const c_char, *mut i32, i32, i32, *const c_char, i32) -> bool;
type ComboFn =
    extern "system" fn(*const c_char, *mut i32, *const *const c_char, i32, i32) -> bool;
type ButtonFn = extern "system" fn(*const c_char, *const ImVec2) -> bool;
type BeginDisabledFn = extern "system" fn(bool);
type EndDisabledFn = extern "system" fn();
type BeginItemTooltipFn = extern "system" fn() -> bool;
type EndTooltipFn = extern "system" fn();
type IsItemHoveredFn = extern "system" fn(i32) -> bool;
type CollapsingHeaderFn = extern "system" fn(*const c_char, i32) -> bool;

struct Table {
    text: Option<TextUnformattedFn>,
    separator: Option<SeparatorFn>,
    spacing: Option<SpacingFn>,
    same_line: Option<SameLineFn>,
    checkbox: Option<CheckboxFn>,
    slider_int: Option<SliderIntFn>,
    combo: Option<ComboFn>,
    button: Option<ButtonFn>,
    begin_disabled: Option<BeginDisabledFn>,
    end_disabled: Option<EndDisabledFn>,
    begin_item_tooltip: Option<BeginItemTooltipFn>,
    end_tooltip: Option<EndTooltipFn>,
    is_item_hovered: Option<IsItemHoveredFn>,
    collapsing_header: Option<CollapsingHeaderFn>,
}

static TABLE: OnceLock<Option<Table>> = OnceLock::new();

unsafe fn slot<T>(base: *const c_void, idx: usize) -> Option<T> {
    assert_eq!(std::mem::size_of::<T>(), std::mem::size_of::<*const c_void>());
    let entries = base.cast::<*const c_void>();
    let ptr = *entries.add(idx);
    if ptr.is_null() {
        None
    } else {
        Some(std::mem::transmute_copy(&ptr))
    }
}

/// 从 ReShade 模块获取 ImGui 函数表；若版本不受支持或 ReShade 未带 GUI 支持则返回 false。
pub unsafe fn bind(func: Option<extern "system" fn(u32) -> *const c_void>) -> bool {
    let table = TABLE.get_or_init(|| {
        let Some(func) = func else { return None };
        for &version in VERSIONS {
            let base = func(version);
            if base.is_null() {
                continue;
            }
            let Some(ix) = indices_for(version) else { continue };
            BOUND_VERSION.store(version, Ordering::Relaxed);
            return Some(Table {
                text: slot(base, ix.text_unformatted),
                separator: slot(base, ix.separator),
                spacing: slot(base, ix.spacing),
                same_line: slot(base, ix.same_line),
                checkbox: slot(base, ix.checkbox),
                slider_int: slot(base, ix.slider_int),
                combo: slot(base, ix.combo),
                button: slot(base, ix.button),
                begin_disabled: slot(base, ix.begin_disabled),
                end_disabled: slot(base, ix.end_disabled),
                begin_item_tooltip: ix
                    .begin_item_tooltip
                    .and_then(|i| slot(base, i)),
                end_tooltip: slot(base, ix.end_tooltip),
                is_item_hovered: slot(base, ix.is_item_hovered),
                collapsing_header: slot(base, ix.collapsing_header),
            });
        }
        None
    });
    table.is_some()
}

pub fn available() -> bool {
    TABLE.get().map(|t| t.is_some()).unwrap_or(false)
}

/// 实际绑定的 ImGui 函数表版本，0 表示未绑定。
pub fn bound_version() -> u32 {
    BOUND_VERSION.load(Ordering::Relaxed)
}

#[macro_export]
macro_rules! cz {
    ($s:literal) => {
        unsafe { std::ffi::CStr::from_bytes_with_nul_unchecked(concat!($s, "\0").as_bytes()) }
    };
}

fn t() -> Option<&'static Table> {
    TABLE.get().and_then(|t| t.as_ref())
}

pub fn text(s: &CStr) {
    if let Some(t) = t().and_then(|t| t.text) {
        t(s.as_ptr(), std::ptr::null());
    }
}

pub fn separator() {
    if let Some(t) = t().and_then(|t| t.separator) {
        t();
    }
}

pub fn spacing() {
    if let Some(t) = t().and_then(|t| t.spacing) {
        t();
    }
}

pub fn same_line() {
    if let Some(t) = t().and_then(|t| t.same_line) {
        t(0.0, -1.0);
    }
}

pub fn begin_disabled(disabled: bool) {
    if let Some(t) = t().and_then(|t| t.begin_disabled) {
        t(disabled);
    }
}

pub fn end_disabled() {
    if let Some(t) = t().and_then(|t| t.end_disabled) {
        t();
    }
}

pub fn checkbox(label: &CStr, value: &mut bool) -> bool {
    match t().and_then(|t| t.checkbox) {
        Some(f) => f(label.as_ptr(), value),
        None => false,
    }
}

pub fn slider_int(label: &CStr, value: &mut i32, min: i32, max: i32, format: &CStr) -> bool {
    match t().and_then(|t| t.slider_int) {
        Some(f) => f(label.as_ptr(), value, min, max, format.as_ptr(), 0),
        None => false,
    }
}

pub fn combo(label: &CStr, current: &mut i32, items: &[&CStr]) -> bool {
    match t().and_then(|t| t.combo) {
        Some(f) => {
            let ptrs: Vec<*const c_char> = items.iter().map(|s| s.as_ptr()).collect();
            f(label.as_ptr(), current, ptrs.as_ptr(), ptrs.len() as i32, -1)
        }
        None => false,
    }
}

pub fn button(label: &CStr) -> bool {
    match t().and_then(|t| t.button) {
        Some(f) => {
            let zero = ImVec2 { x: 0.0, y: 0.0 };
            f(label.as_ptr(), &zero)
        }
        None => false,
    }
}

pub fn collapsing_header(label: &CStr) -> bool {
    match t().and_then(|t| t.collapsing_header) {
        Some(f) => f(label.as_ptr(), 0),
        None => false,
    }
}

pub fn tooltip(text_str: &CStr) {
    if let Some(tb) = t() {
        if let (Some(begin), Some(end), Some(text)) =
            (tb.begin_item_tooltip, tb.end_tooltip, tb.text)
        {
            if begin() {
                text(text_str.as_ptr(), std::ptr::null());
                end();
            }
        }
    }
}

pub fn is_item_hovered() -> bool {
    match t().and_then(|t| t.is_item_hovered) {
        Some(f) => f(0),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::size_of;

    #[test]
    fn abi_sizes_and_version_tables() {
        assert_eq!(size_of::<ImVec2>(), 8);
        assert_eq!(size_of::<TextUnformattedFn>(), 8);
        assert_eq!(indices_for(19310).unwrap().text_unformatted, 103);
        assert_eq!(indices_for(19310).unwrap().checkbox, 115);
        assert_eq!(indices_for(19310).unwrap().slider_int, 149);
        assert_eq!(indices_for(19310).unwrap().collapsing_header, 187);
        assert_eq!(indices_for(19222).unwrap().collapsing_header, 188);
        assert_eq!(indices_for(18600).unwrap().begin_item_tooltip, None);
        assert!(VERSIONS.windows(2).all(|w| w[0] > w[1]));
    }
}
