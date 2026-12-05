//! Lua 脚本引擎：加载外部 .lua 配置来替换转换逻辑，无需重新编译。
//!
//! 脚本契约（两个函数）：
//!   get_left(input)  -> string   取左边文本框内容，可做预处理
//!   set_right(input) -> string   用户在这里写转换逻辑，返回值进入右边文本框
//!
//! 安全策略：
//!   1. 只加载 string/table/math/utf8/coroutine 安全标准库，杜绝 io/os/package/debug
//!   2. 显式清空残留的危险全局名与动态代码加载函数
//!   3. 内存上限 64 MiB、指令上限 5000 万条（防死循环）
//!   4. 静态扫描源码里的非文本操作模式，加载时给出安全警告

use mlua::{Function, HookTriggers, Lua, LuaOptions, StdLib, Value, VmState};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

/// 默认配置名称
pub const DEFAULT_SCRIPT_NAME: &str = "默认 · 金手指转 CAT/CODE";

/// 内置默认脚本：行为对齐原 Python 版的 后端/转换.py
pub const DEFAULT_SCRIPT: &str = r#"-- 默认配置：金手指 XML -> CAT/CODE 文本
-- 逐行去掉首尾空白，CODE 行统一大写。

function get_left(input)
    return input
end

function set_right(input)
    local result = {}
    for line in (input .. "\n"):gmatch("([^\n]*)\n") do
        local s = line:gsub("^%s+", ""):gsub("%s+$", "")
        if s:upper():find("^CODE") then
            s = s:upper()
        end
        result[#result + 1] = s
    end
    if result[#result] == "" and input:sub(-1) == "\n" then
        result[#result] = nil
    end
    return table.concat(result, "\n")
end
"#;

/// 新建配置时写入的模板
pub const NEW_CONFIG_TEMPLATE: &str = r#"-- ============================================================
-- 金手指格式转换器 · 新配置模板
-- ------------------------------------------------------------
-- 引擎会依次调用两个函数：
--   1. get_left(input)  取左边文本框内容，可在这里做预处理
--   2. set_right(input) 把结果输出到右边文本框 —— 你的转换逻辑写在这里
-- 只用 string / table 等文本操作即可，不需要重新编译本软件。
-- 保存为 .lua 文件，再点「选择配置」加载它。
-- ============================================================

function get_left(input)
    -- 这里拿到的就是左边文本框的原文
    return input
end

function set_right(input)
    -- TODO: 在这里写你自己的转换逻辑
    -- 例：把每行变成大写
    -- local lines = {}
    -- for line in (input .. "\n"):gmatch("([^\n]*)\n") do
    --     lines[#lines + 1] = line:upper()
    -- end
    -- return table.concat(lines, "\n")

    return input
end
"#;

/// 示例配置：XML 里提取 <codes> 内容
pub const EXAMPLE_XML_TO_CODES: &str = r#"-- 示例：从 usrcheat.xml 中抓取 <codes> 行
function get_left(input)
    return input
end

function set_right(input)
    local out = {}
    for code in input:gmatch("<codes>(.-)</codes>") do
        code = code:gsub("^%s+", ""):gsub("%s+$", "")
        if code ~= "" then out[#out + 1] = code end
    end
    return table.concat(out, "\n")
end
"#;

const MAX_INSTRUCTIONS: u64 = 50_000_000;
const MEMORY_LIMIT: usize = 64 * 1024 * 1024;

/// 静态扫描发现的危险调用模式（模式串, 说明）
const RISKY_PATTERNS: &[(&str, &str)] = &[
    ("io.", "文件 I/O"),
    ("os.", "系统命令"),
    ("require(", "模块加载"),
    ("dofile(", "执行外部文件"),
    ("loadfile(", "加载外部文件"),
    ("load(", "动态代码执行"),
    ("loadstring(", "动态代码执行"),
    ("debug.", "调试库"),
    ("package.", "包管理"),
    ("collectgarbage(", "运行时控制"),
    ("getmetatable(", "元表访问"),
    ("setmetatable(", "元表修改"),
    ("rawget(", "绕过元表访问"),
    ("rawset(", "绕过元表写入"),
];

/// 去掉 Lua 注释，避免模板注释中的示例词触发误报
fn strip_comments(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut in_block = false;
    let mut in_string: Option<u8> = None;
    let bytes = source.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if in_block {
            if c == b']' && i + 1 < bytes.len() && bytes[i + 1] == b']' {
                in_block = false;
                i += 2;
                continue;
            }
            out.push(' ');
            i += 1;
            continue;
        }
        if let Some(q) = in_string {
            out.push(c as char);
            if c == b'\\' && i + 1 < bytes.len() {
                out.push(bytes[i + 1] as char);
                i += 2;
                continue;
            }
            if c == q {
                in_string = None;
            }
            i += 1;
            continue;
        }
        if c == b'"' || c == b'\'' {
            in_string = Some(c);
            out.push(c as char);
            i += 1;
            continue;
        }
        if c == b'-' && i + 1 < bytes.len() && bytes[i + 1] == b'-' {
            if i + 2 < bytes.len() && bytes[i + 2] == b'[' {
                in_block = true;
                i += 3;
                continue;
            }
            while i < bytes.len() && bytes[i] != b'\n' {
                out.push(' ');
                i += 1;
            }
            continue;
        }
        out.push(c as char);
        i += 1;
    }
    out
}

/// 返回 (警告列表, 危险调用证据)
pub fn scan_safety(source: &str) -> Vec<String> {
    let code = strip_comments(source);
    let mut found = Vec::new();
    for (pattern, label) in RISKY_PATTERNS {
        if code.contains(pattern) {
            found.push(format!("发现 {} 调用（{}），脚本已限制在运行沙箱内。", label, pattern));
        }
    }
    found
}

pub struct LoadInfo {
    pub name: String,
    pub warnings: Vec<String>,
    pub error: Option<String>,
}

pub struct ConvertOutcome {
    pub output: String,
    pub error: Option<String>,
    pub elapsed_ms: u128,
}

pub struct LuaEngine {
    lua: Lua,
    budget: Arc<AtomicU64>,
    pub name: String,
    pub source: String,
    pub warnings: Vec<String>,
    pub loaded: bool,
}

impl LuaEngine {
    /// 创建沙箱化的 Lua 状态，并加载默认脚本
    pub fn new() -> Result<Self, String> {
        let lua = Lua::new_with(
            StdLib::STRING | StdLib::TABLE | StdLib::MATH | StdLib::UTF8 | StdLib::COROUTINE,
            LuaOptions::default(),
        )
        .map_err(|e| format!("Lua 初始化失败：{e}"))?;

        // 显式清除危险全局：即便将来换 Lua 版本也不会漏
        let globals = lua.globals();
        for key in [
            "io", "os", "package", "debug", "require", "dofile", "loadfile", "load",
            "loadstring", "collectgarbage", "module", "newproxy",
        ] {
            let _ = globals.set(key, Value::Nil);
        }

        let _ = lua.set_memory_limit(MEMORY_LIMIT);

        let budget = Arc::new(AtomicU64::new(0));
        let hook_budget = budget.clone();
        lua.set_hook(
            HookTriggers {
                every_nth_instruction: Some(1000),
                ..Default::default()
            },
            move |_, _| {
                if hook_budget.fetch_add(1000, Ordering::Relaxed) > MAX_INSTRUCTIONS {
                    return Err(mlua::Error::RuntimeError(
                        "脚本执行超过指令上限，可能陷入死循环，已中止。".to_string(),
                    ));
                }
                Ok(VmState::Continue)
            },
        )
        .map_err(|e| format!("安装指令钩子失败：{e}"))?;

        let mut engine = Self {
            lua,
            budget,
            name: String::new(),
            source: String::new(),
            warnings: Vec::new(),
            loaded: false,
        };
        let info = engine.load(DEFAULT_SCRIPT_NAME, DEFAULT_SCRIPT);
        if let Some(err) = info.error {
            return Err(format!("默认脚本加载失败：{err}"));
        }
        Ok(engine)
    }

    /// 加载一段脚本源码；错误通过 LoadInfo 返回，不破坏当前已加载的脚本
    pub fn load(&mut self, name: &str, source: &str) -> LoadInfo {
        let warnings = scan_safety(source);
        // 在临时闭包中验证脚本语法与契约，失败则保留旧脚本
        let check = (|| -> Result<(), String> {
            self.lua
                .load(source)
                .set_name(name)
                .exec()
                .map_err(|e| format!("语法错误：{e}"))?;
            let globals = self.lua.globals();
            for func in ["get_left", "set_right"] {
                match globals.get::<Value>(func) {
                    Ok(Value::Function(_)) => {}
                    Ok(_) => return Err(format!("缺少函数 {func}() 或它不是函数")),
                    Err(e) => return Err(format!("读取 {func} 失败：{e}")),
                }
            }
            Ok(())
        })();

        if let Err(err) = check {
            return LoadInfo {
                name: self.name.clone(),
                warnings,
                error: Some(err),
            };
        }

        self.name = name.to_string();
        self.source = source.to_string();
        self.warnings = warnings.clone();
        self.loaded = true;
        LoadInfo {
            name: name.to_string(),
            warnings,
            error: None,
        }
    }

    /// 从文件加载配置
    pub fn load_file(&mut self, path: &std::path::Path) -> LoadInfo {
        let name = path
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| path.to_string_lossy().to_string());
        match std::fs::read_to_string(path) {
            Ok(source) => self.load(&name, &source),
            Err(e) => LoadInfo {
                name,
                warnings: Vec::new(),
                error: Some(format!("读取文件失败：{e}")),
            },
        }
    }

    /// 执行转换：get_left -> set_right
    pub fn convert(&mut self, input: &str) -> ConvertOutcome {
        let start = Instant::now();
        if !self.loaded {
            return ConvertOutcome {
                output: String::new(),
                error: Some("没有加载任何配置脚本".to_string()),
                elapsed_ms: 0,
            };
        }
        self.budget.store(0, Ordering::Relaxed);
        let result = (|| -> Result<String, String> {
            let globals = self.lua.globals();
            let get_left: Function = globals
                .get("get_left")
                .map_err(|e| format!("取 get_left 失败：{e}"))?;
            let set_right: Function = globals
                .get("set_right")
                .map_err(|e| format!("取 set_right 失败：{e}"))?;
            let left: Value = get_left
                .call(input)
                .map_err(|e| format!("get_left() 出错：{e}"))?;
            let left_text = value_to_string(&left)?;
            let right: Value = set_right
                .call(left_text)
                .map_err(|e| format!("set_right() 出错：{e}"))?;
            value_to_string(&right)
        })();

        match result {
            Ok(output) => ConvertOutcome {
                output,
                error: None,
                elapsed_ms: start.elapsed().as_millis(),
            },
            Err(error) => ConvertOutcome {
                output: String::new(),
                error: Some(error),
                elapsed_ms: start.elapsed().as_millis(),
            },
        }
    }

}

fn value_to_string(v: &Value) -> Result<String, String> {
    match v {
        Value::String(s) => s
            .to_str()
            .map(|s| s.to_string())
            .map_err(|e| format!("返回值不是有效 UTF-8：{e}")),
        Value::Nil => Err("脚本没有返回值（请检查 set_right 是否 return）".to_string()),
        Value::Number(n) => Ok(n.to_string()),
        Value::Integer(i) => Ok(i.to_string()),
        Value::Boolean(b) => Ok(b.to_string()),
        other => Err(format!(
            "脚本返回了不支持的类型 {:?}，请返回字符串",
            other.type_name()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_script_trims_and_uppercases_code() {
        let mut engine = LuaEngine::new().unwrap();
        let out = engine.convert("  hello  \n  code 0 ab  \nplain text\n");
        assert!(out.error.is_none(), "{:?}", out.error);
        assert_eq!(out.output, "hello\nCODE 0 AB\nplain text");
    }

    #[test]
    fn custom_script_is_hot_swappable() {
        let mut engine = LuaEngine::new().unwrap();
        let info = engine.load(
            "test",
            "function get_left(x) return x end\nfunction set_right(x) return x:gsub('a','Z') end",
        );
        assert!(info.error.is_none(), "{:?}", info.error);
        let out = engine.convert("aab");
        assert_eq!(out.output, "ZZb");
    }

    #[test]
    fn safety_scan_flags_os_calls() {
        let warnings = scan_safety("function f() os.execute('x') end");
        assert!(warnings.iter().any(|w| w.contains("os.")));
        // 注释里的同名文字不应触发
        let clean = scan_safety("-- os.execute 只是注释\nfunction f() return 1 end");
        assert!(clean.is_empty());
    }

    #[test]
    fn sandbox_blocks_dangerous_globals() {
        let mut engine = LuaEngine::new().unwrap();
        let info = engine.load(
            "sandbox",
            "function get_left(x) return x end\nfunction set_right(x) return tostring(io) .. tostring(os) end",
        );
        assert!(info.error.is_none());
        let out = engine.convert("x");
        assert_eq!(out.output, "nilnil");
    }
}
