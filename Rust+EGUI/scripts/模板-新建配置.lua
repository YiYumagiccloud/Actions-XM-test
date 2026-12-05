-- ============================================================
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
