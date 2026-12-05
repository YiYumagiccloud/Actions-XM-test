-- 示例：从 usrcheat.xml 中抓取 <codes> 行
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
