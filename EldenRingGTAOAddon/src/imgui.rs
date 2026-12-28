//! ABI 精确的 ReShade Dear ImGui 函数表绑定（ImGui 1.93.10）。
//!
//! 索引来自 crosire/reshade `include/reshade_overlay.hpp` 的
//! `imgui_function_table_19310` 结构声明，并与
//! `source/imgui_function_table_19310.cpp` 的初始化顺序逐项核对。
//! ReShade 会按系统语言自动加载中文字体（简体中文为 msyh.ttc / simsun.ttc），
//! 因此面板中直接使用 UTF-8 中文文案即可正常显示。

use std::ffi::{c_char, c_void, CStr};
use std::sync::OnceLock;

pub const IMGUI_VERSION_NUM: u32 = 19310;

// 函数表槽位（已与 ReShade main 分支逐项核对）
const IDX_SEPARATOR: usize = 80;
const IDX_SAME_LINE: usize = 81;
const IDX_SPACING: usize = 83;
const IDX_TEXT_UNFORMATTED: usize = 103;
const IDX_BUTTON: usize = 111;
const IDX_CHECKBOX: usize = 115;
const IDX_COMBO: usize = 129;
const IDX_SLIDER_INT: usize = 149;
const IDX_COLLAPSING_HEADER: usize = 187;
const IDX_END_TOOLTIP: usize = 219;
const IDX_BEGIN_ITEM_TOOLTIP: usize = 221;
const IDX_BEGIN_DISABLED: usize = 279;
const IDX_END_DISABLED: usize = 280;
const IDX_IS_ITEM_HOVERED: usize = 287;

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
    text: TextUnformattedFn,
    separator: SeparatorFn,
    spacing: SpacingFn,
    same_line: SameLineFn,
    checkbox: CheckboxFn,
    slider_int: SliderIntFn,
    combo: ComboFn,
    button: ButtonFn,
    begin_disabled: BeginDisabledFn,
    end_disabled: EndDisabledFn,
    begin_item_tooltip: BeginItemTooltipFn,
    end_tooltip: EndTooltipFn,
    is_item_hovered: IsItemHoveredFn,
    collapsing_header: CollapsingHeaderFn,
}

static TABLE: OnceLock<Option<Table>> = OnceLock::new();

unsafe fn slot<T>(base: *const c_void, idx: usize) -> T {
    assert_eq!(std::mem::size_of::<T>(), std::mem::size_of::<*const c_void>());
    let entries = base.cast::<*const c_void>();
    std::mem::transmute_copy(&*entries.add(idx))
}

/// 从 ReShade 模块获取 ImGui 函数表；若 ReShade 未带 GUI 支持则返回 false。
pub unsafe fn bind(func: Option<extern "system" fn(u32) -> *const c_void>) -> bool {
    let table = TABLE.get_or_init(|| {
        let Some(func) = func else { return None };
        let base = func(IMGUI_VERSION_NUM);
        if base.is_null() {
            return None;
        }
        Some(Table {
            text: slot(base, IDX_TEXT_UNFORMATTED),
            separator: slot(base, IDX_SEPARATOR),
            spacing: slot(base, IDX_SPACING),
            same_line: slot(base, IDX_SAME_LINE),
            checkbox: slot(base, IDX_CHECKBOX),
            slider_int: slot(base, IDX_SLIDER_INT),
            combo: slot(base, IDX_COMBO),
            button: slot(base, IDX_BUTTON),
            begin_disabled: slot(base, IDX_BEGIN_DISABLED),
            end_disabled: slot(base, IDX_END_DISABLED),
            begin_item_tooltip: slot(base, IDX_BEGIN_ITEM_TOOLTIP),
            end_tooltip: slot(base, IDX_END_TOOLTIP),
            is_item_hovered: slot(base, IDX_IS_ITEM_HOVERED),
            collapsing_header: slot(base, IDX_COLLAPSING_HEADER),
        })
    });
    table.is_some()
}

pub fn available() -> bool {
    TABLE.get().map(|t| t.is_some()).unwrap_or(false)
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
    if let Some(t) = t() {
        (t.text)(s.as_ptr(), std::ptr::null());
    }
}

pub fn separator() {
    if let Some(t) = t() {
        (t.separator)();
    }
}

pub fn spacing() {
    if let Some(t) = t() {
        (t.spacing)();
    }
}

pub fn same_line() {
    if let Some(t) = t() {
        (t.same_line)(0.0, -1.0);
    }
}

pub fn begin_disabled(disabled: bool) {
    if let Some(t) = t() {
        (t.begin_disabled)(disabled);
    }
}

pub fn end_disabled() {
    if let Some(t) = t() {
        (t.end_disabled)();
    }
}

pub fn checkbox(label: &CStr, value: &mut bool) -> bool {
    match t() {
        Some(t) => (t.checkbox)(label.as_ptr(), value),
        None => false,
    }
}

pub fn slider_int(label: &CStr, value: &mut i32, min: i32, max: i32, format: &CStr) -> bool {
    match t() {
        Some(t) => (t.slider_int)(label.as_ptr(), value, min, max, format.as_ptr(), 0),
        None => false,
    }
}

pub fn combo(label: &CStr, current: &mut i32, items: &[&CStr]) -> bool {
    match t() {
        Some(t) => {
            let ptrs: Vec<*const c_char> = items.iter().map(|s| s.as_ptr()).collect();
            (t.combo)(label.as_ptr(), current, ptrs.as_ptr(), ptrs.len() as i32, -1)
        }
        None => false,
    }
}

pub fn button(label: &CStr) -> bool {
    match t() {
        Some(t) => {
            let zero = ImVec2 { x: 0.0, y: 0.0 };
            (t.button)(label.as_ptr(), &zero)
        }
        None => false,
    }
}

pub fn collapsing_header(label: &CStr) -> bool {
    match t() {
        Some(t) => (t.collapsing_header)(label.as_ptr(), 0),
        None => false,
    }
}

pub fn tooltip(text_str: &CStr) {
    if let Some(t) = t() {
        if (t.begin_item_tooltip)() {
            (t.text)(text_str.as_ptr(), std::ptr::null());
            (t.end_tooltip)();
        }
    }
}

pub fn is_item_hovered() -> bool {
    match t() {
        Some(t) => (t.is_item_hovered)(0),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::size_of;

    #[test]
    fn abi_sizes() {
        assert_eq!(size_of::<ImVec2>(), 8);
        assert_eq!(size_of::<TextUnformattedFn>(), 8);
        assert_eq!(IDX_TEXT_UNFORMATTED, 103);
        assert_eq!(IDX_CHECKBOX, 115);
        assert_eq!(IDX_SLIDER_INT, 149);
    }
}
