-- Minimal, fast, zero-dependency JSON encoder/decoder for LuaJIT / Love2D
local json = {}

local escape_char_map = {
    ["\\"] = "\\\\",
    ["\""] = "\\\"",
    ["\b"] = "\\b",
    ["\f"] = "\\f",
    ["\n"] = "\\n",
    ["\r"] = "\\r",
    ["\t"] = "\\t",
}

local function escape_char(c)
    return escape_char_map[c] or string.format("\\u%04x", c:byte())
end

local function encode_string(s)
    return '"' .. s:gsub('[%z\1-\31\\"]', escape_char) .. '"'
end

local function is_array(t)
    local max_i = 0
    local count = 0
    for k, _ in pairs(t) do
        if type(k) ~= "number" or k <= 0 or math.floor(k) ~= k then
            return false
        end
        if k > max_i then max_i = k end
        count = count + 1
    end
    return max_i == count
end

local function encode_value(v)
    local tv = type(v)
    if v == nil then
        return "null"
    elseif tv == "boolean" then
        return v and "true" or "false"
    elseif tv == "number" then
        if v ~= v or v == math.huge or v == -math.huge then
            return "0"
        end
        return string.format("%.10g", v)
    elseif tv == "string" then
        return encode_string(v)
    elseif tv == "table" then
        if next(v) == nil then
            -- Empty table: check metatable hint or default to []
            local mt = getmetatable(v)
            if mt and mt.__jsontype == "object" then
                return "{}"
            end
            return "[]"
        end
        if is_array(v) then
            local parts = {}
            for i = 1, #v do
                parts[i] = encode_value(v[i])
            end
            return "[" .. table.concat(parts, ",") .. "]"
        else
            local parts = {}
            for k, val in pairs(v) do
                parts[#parts + 1] = encode_string(tostring(k)) .. ":" .. encode_value(val)
            end
            return "{" .. table.concat(parts, ",") .. "}"
        end
    end
    return "null"
end

function json.encode(v)
    return encode_value(v)
end

-- Decoder
local function skip_ws(str, i)
    local _, e = str:find("^[ \t\r\n]*", i)
    return (e or i - 1) + 1
end

local parse_value

local function parse_string(str, i)
    i = i + 1 -- skip opening quote
    local out = {}
    local start = i
    local len = #str
    while i <= len do
        local c = str:byte(i)
        if c == 34 then -- '"'
            if i > start then out[#out + 1] = str:sub(start, i - 1) end
            return table.concat(out), i + 1
        elseif c == 92 then -- '\'
            if i > start then out[#out + 1] = str:sub(start, i - 1) end
            local nxt = str:sub(i + 1, i + 1)
            if nxt == '"' then out[#out + 1] = '"'
            elseif nxt == "\\" then out[#out + 1] = "\\"
            elseif nxt == "/" then out[#out + 1] = "/"
            elseif nxt == "b" then out[#out + 1] = "\b"
            elseif nxt == "f" then out[#out + 1] = "\f"
            elseif nxt == "n" then out[#out + 1] = "\n"
            elseif nxt == "r" then out[#out + 1] = "\r"
            elseif nxt == "t" then out[#out + 1] = "\t"
            elseif nxt == "u" then
                local hex = str:sub(i + 2, i + 5)
                local code = tonumber(hex, 16) or 63
                if code < 128 then
                    out[#out + 1] = string.char(code)
                else
                    out[#out + 1] = "?"
                end
                i = i + 4
            end
            i = i + 2
            start = i
        else
            i = i + 1
        end
    end
    error("Unterminated JSON string")
end

local function parse_number(str, i)
    local s, e = str:find("^-?%d+%.?%d*[eE]?[+-]?%d*", i)
    if not s then error("Invalid JSON number at " .. i) end
    return tonumber(str:sub(s, e)), e + 1
end

local function parse_array(str, i)
    i = skip_ws(str, i + 1)
    local arr = {}
    if str:byte(i) == 93 then return arr, i + 1 end -- ']'
    local idx = 1
    while true do
        local val
        val, i = parse_value(str, i)
        arr[idx] = val
        idx = idx + 1
        i = skip_ws(str, i)
        local c = str:byte(i)
        if c == 93 then return arr, i + 1
        elseif c == 44 then i = skip_ws(str, i + 1)
        else error("Expected ',' or ']' in array at " .. i) end
    end
end

local function parse_object(str, i)
    i = skip_ws(str, i + 1)
    local obj = {}
    if str:byte(i) == 125 then return obj, i + 1 end -- '}'
    while true do
        if str:byte(i) ~= 34 then error("Expected string key at " .. i) end
        local key
        key, i = parse_string(str, i)
        i = skip_ws(str, i)
        if str:byte(i) ~= 58 then error("Expected ':' at " .. i) end
        i = skip_ws(str, i + 1)
        local val
        val, i = parse_value(str, i)
        obj[key] = val
        i = skip_ws(str, i)
        local c = str:byte(i)
        if c == 125 then return obj, i + 1
        elseif c == 44 then i = skip_ws(str, i + 1)
        else error("Expected ',' or '}' in object at " .. i) end
    end
end

parse_value = function(str, i)
    i = skip_ws(str, i)
    local c = str:byte(i)
    if c == 34 then return parse_string(str, i)
    elseif c == 123 then return parse_object(str, i)
    elseif c == 91 then return parse_array(str, i)
    elseif c == 116 then return true, i + 4 -- true
    elseif c == 102 then return false, i + 5 -- false
    elseif c == 110 then return nil, i + 4 -- null
    else return parse_number(str, i) end
end

function json.decode(str)
    if not str or str == "" then return nil end
    local val = parse_value(str, 1)
    return val
end

return json
