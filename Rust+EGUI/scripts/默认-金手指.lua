-- 默认配置：金手指 XML -> CAT/CODE 文本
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
