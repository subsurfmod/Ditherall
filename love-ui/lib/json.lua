-- Strict, zero-dependency, Unicode-aware JSON encoder/decoder for LuaJIT / Love2D
-- Preserves empty objects {} vs empty arrays [], UTF-16 surrogate pairs, exact 53-bit integers,
-- optional json.null sentinel, and rejects malformed/trailing JSON.
local json = {}

local object_mt = { __jsontype = "object" }
local array_mt = { __jsontype = "array" }

json.null = setmetatable({}, {
    __jsontype = "null",
    __tostring = function() return "null" end,
})

function json.object(t)
    t = t or {}
    return setmetatable(t, object_mt)
end

function json.array(t)
    t = t or {}
    return setmetatable(t, array_mt)
end

function json.is_object(t)
    if type(t) ~= "table" then return false end
    local mt = getmetatable(t)
    return mt ~= nil and mt.__jsontype == "object"
end

function json.is_array(t)
    if type(t) ~= "table" then return false end
    local mt = getmetatable(t)
    return mt ~= nil and mt.__jsontype == "array"
end

function json.deep_copy(v)
    if type(v) ~= "table" or v == json.null then
        return v
    end
    local out = {}
    for k, val in pairs(v) do
        out[k] = json.deep_copy(val)
    end
    local mt = getmetatable(v)
    if mt == object_mt or mt == array_mt then
        setmetatable(out, mt)
    elseif mt and mt.__jsontype == "object" then
        setmetatable(out, object_mt)
    elseif mt and mt.__jsontype == "array" then
        setmetatable(out, array_mt)
    end
    return out
end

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

local function is_pure_array(t)
    local max_i = 0
    local count = 0
    for k, _ in pairs(t) do
        if type(k) ~= "number" or k <= 0 or math.floor(k) ~= k then
            return false, 0
        end
        if k > max_i then max_i = k end
        count = count + 1
    end
    if count == 0 then
        return false, 0
    end
    return max_i == count, max_i
end

local SAFE_INT_LIMIT = 9007199254740992 -- 2^53

local function encode_number(v)
    if v ~= v or v == math.huge or v == -math.huge then
        error("Cannot encode non-finite number in JSON")
    end
    if v == 0 then
        return "0"
    end
    if v == math.floor(v) and v >= -SAFE_INT_LIMIT and v <= SAFE_INT_LIMIT then
        return string.format("%.0f", v)
    end
    return string.format("%.17g", v)
end

local function encode_value(v)
    if v == nil or v == json.null then
        return "null"
    end
    local tv = type(v)
    if tv == "boolean" then
        return v and "true" or "false"
    elseif tv == "number" then
        return encode_number(v)
    elseif tv == "string" then
        return encode_string(v)
    elseif tv == "table" then
        local mt = getmetatable(v)
        local jtype = mt and mt.__jsontype or nil

        if next(v) == nil then
            if jtype == "object" then
                return "{}"
            end
            return "[]"
        end

        if jtype == "object" then
            local parts = {}
            for k, val in pairs(v) do
                if val ~= nil then
                    parts[#parts + 1] = encode_string(tostring(k)) .. ":" .. encode_value(val)
                end
            end
            return "{" .. table.concat(parts, ",") .. "}"
        end

        local arr_ok, max_i = is_pure_array(v)
        if jtype == "array" or arr_ok then
            local n = max_i
            if jtype == "array" then
                for k, _ in pairs(v) do
                    if type(k) == "number" and k > n and math.floor(k) == k then
                        n = k
                    end
                end
            end
            local parts = {}
            for i = 1, n do
                parts[i] = encode_value(v[i])
            end
            return "[" .. table.concat(parts, ",") .. "]"
        else
            local parts = {}
            for k, val in pairs(v) do
                if val ~= nil then
                    parts[#parts + 1] = encode_string(tostring(k)) .. ":" .. encode_value(val)
                end
            end
            return "{" .. table.concat(parts, ",") .. "}"
        end
    end
    error("Cannot encode unsupported Lua type in JSON: " .. tv)
end

function json.encode(v)
    return encode_value(v)
end

-- UTF-8 encoder for Unicode code points U+0000..U+10FFFF
local function codepoint_to_utf8(cp)
    if cp < 0 or cp > 0x10FFFF then
        error("Unicode codepoint out of range: " .. tostring(cp))
    elseif cp < 0x80 then
        return string.char(cp)
    elseif cp < 0x800 then
        local b1 = 0xC0 + math.floor(cp / 64)
        local b2 = 0x80 + (cp % 64)
        return string.char(b1, b2)
    elseif cp < 0x10000 then
        local b1 = 0xE0 + math.floor(cp / 4096)
        local b2 = 0x80 + (math.floor(cp / 64) % 64)
        local b3 = 0x80 + (cp % 64)
        return string.char(b1, b2, b3)
    else
        local b1 = 0xF0 + math.floor(cp / 262144)
        local b2 = 0x80 + (math.floor(cp / 4096) % 64)
        local b3 = 0x80 + (math.floor(cp / 64) % 64)
        local b4 = 0x80 + (cp % 64)
        return string.char(b1, b2, b3, b4)
    end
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
        elseif c < 32 then
            error("Unescaped control character in JSON string at " .. i)
        elseif c == 92 then -- '\'
            if i > start then out[#out + 1] = str:sub(start, i - 1) end
            if i + 1 > len then error("Unterminated escape in JSON string at " .. i) end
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
                if #hex ~= 4 or not hex:match("^%x%x%x%x$") then
                    error("Invalid \\u escape in JSON string at " .. i)
                end
                local code = tonumber(hex, 16)
                if code >= 0xD800 and code <= 0xDBFF then
                    -- High surrogate: check for following low surrogate \uDC00..\uDFFF
                    if str:sub(i + 6, i + 7) == "\\u" then
                        local hex2 = str:sub(i + 8, i + 11)
                        if #hex2 == 4 and hex2:match("^%x%x%x%x$") then
                            local low = tonumber(hex2, 16)
                            if low >= 0xDC00 and low <= 0xDFFF then
                                local cp = 0x10000 + (code - 0xD800) * 1024 + (low - 0xDC00)
                                out[#out + 1] = codepoint_to_utf8(cp)
                                i = i + 10
                            else
                                out[#out + 1] = "\239\191\189" -- U+FFFD replacement
                                i = i + 4
                            end
                        else
                            error("Invalid low surrogate escape at " .. (i + 6))
                        end
                    else
                        out[#out + 1] = "\239\191\189" -- U+FFFD replacement for lone surrogate
                        i = i + 4
                    end
                elseif code >= 0xDC00 and code <= 0xDFFF then
                    out[#out + 1] = "\239\191\189"
                    i = i + 4
                else
                    out[#out + 1] = codepoint_to_utf8(code)
                    i = i + 4
                end
            else
                error("Invalid escape '\\" .. nxt .. "' in JSON string at " .. i)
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
    local len = #str
    local j = i
    if str:byte(j) == 45 then j = j + 1 end -- '-'
    if j > len then error("Invalid JSON number at " .. i) end
    local d = str:byte(j)
    if d == 48 then -- '0'
        j = j + 1
        local nxt = str:byte(j)
        if nxt and nxt >= 48 and nxt <= 57 then
            error("Leading zero in JSON number at " .. i)
        end
    elseif d >= 49 and d <= 57 then -- '1'..'9'
        j = j + 1
        while j <= len do
            local b = str:byte(j)
            if b >= 48 and b <= 57 then j = j + 1 else break end
        end
    else
        error("Invalid JSON number at " .. i)
    end
    if str:byte(j) == 46 then -- '.'
        j = j + 1
        local frac_start = j
        while j <= len do
            local b = str:byte(j)
            if b >= 48 and b <= 57 then j = j + 1 else break end
        end
        if j == frac_start then error("Missing fractional digits in JSON number at " .. i) end
    end
    local eb = str:byte(j)
    if eb == 101 or eb == 69 then -- 'e' or 'E'
        j = j + 1
        local sb = str:byte(j)
        if sb == 43 or sb == 45 then j = j + 1 end
        local exp_start = j
        while j <= len do
            local b = str:byte(j)
            if b >= 48 and b <= 57 then j = j + 1 else break end
        end
        if j == exp_start then error("Missing exponent digits in JSON number at " .. i) end
    end
    local num = tonumber(str:sub(i, j - 1))
    if not num then error("Invalid JSON number at " .. i) end
    return num, j
end

local function parse_array(str, i, preserve_null)
    i = skip_ws(str, i + 1)
    local arr = setmetatable({}, array_mt)
    if str:byte(i) == 93 then return arr, i + 1 end -- ']'
    local idx = 1
    while true do
        local val
        val, i = parse_value(str, i, preserve_null)
        arr[idx] = val
        idx = idx + 1
        i = skip_ws(str, i)
        local c = str:byte(i)
        if c == 93 then return arr, i + 1
        elseif c == 44 then i = skip_ws(str, i + 1)
        else error("Expected ',' or ']' in array at " .. i) end
    end
end

local function parse_object(str, i, preserve_null)
    i = skip_ws(str, i + 1)
    local obj = setmetatable({}, object_mt)
    if str:byte(i) == 125 then return obj, i + 1 end -- '}'
    while true do
        if str:byte(i) ~= 34 then error("Expected string key at " .. i) end
        local key
        key, i = parse_string(str, i)
        i = skip_ws(str, i)
        if str:byte(i) ~= 58 then error("Expected ':' at " .. i) end
        i = skip_ws(str, i + 1)
        local val
        val, i = parse_value(str, i, preserve_null)
        obj[key] = val
        i = skip_ws(str, i)
        local c = str:byte(i)
        if c == 125 then return obj, i + 1
        elseif c == 44 then i = skip_ws(str, i + 1)
        else error("Expected ',' or '}' in object at " .. i) end
    end
end

parse_value = function(str, i, preserve_null)
    i = skip_ws(str, i)
    local c = str:byte(i)
    if not c then error("Unexpected end of JSON input at " .. i) end
    if c == 34 then return parse_string(str, i)
    elseif c == 123 then return parse_object(str, i, preserve_null)
    elseif c == 91 then return parse_array(str, i, preserve_null)
    elseif c == 116 then
        if str:sub(i, i + 3) ~= "true" then error("Invalid literal at " .. i) end
        return true, i + 4
    elseif c == 102 then
        if str:sub(i, i + 4) ~= "false" then error("Invalid literal at " .. i) end
        return false, i + 5
    elseif c == 110 then
        if str:sub(i, i + 3) ~= "null" then error("Invalid literal at " .. i) end
        if preserve_null then return json.null, i + 4 end
        return nil, i + 4
    else
        return parse_number(str, i)
    end
end

function json.decode(str, opts)
    if not str or str == "" then return nil end
    local preserve_null = opts and opts.preserve_null or false
    local val, next_i = parse_value(str, 1, preserve_null)
    next_i = skip_ws(str, next_i)
    if next_i <= #str then
        error("Trailing data in JSON at position " .. next_i)
    end
    return val
end

return json
