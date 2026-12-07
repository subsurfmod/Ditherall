-- Native Linux file dialogs with real backend discovery & fallback (zenity -> kdialog -> yad -> qarma)
-- QA-027: NEVER silently swallow missing executables or distinguish user cancel from missing tools!
local Dialogs = {}

local function is_windows()
    if love and love.system and love.system.getOS then
        return love.system.getOS() == "Windows"
    end
    return package.config:sub(1, 1) == "\\"
end

local function ps_quote(s)
    -- Strip newlines/control chars and double ASCII + Unicode smart single quotes
    local clean = tostring(s or ""):gsub("[%z\r\n]", ""):gsub("'", "''")
        :gsub("\226\128\152", "''"):gsub("\226\128\153", "''")
        :gsub("\226\128\154", "''"):gsub("\226\128\155", "''")
    return "'" .. clean .. "'"
end

local function utf8_to_utf16le(s)
    local out = {}
    local i, len = 1, #s
    while i <= len do
        local b = s:byte(i)
        local cp = 0xFFFD
        if b < 0x80 then
            cp, i = b, i + 1
        elseif b >= 0xC2 and b <= 0xDF and i + 1 <= len then
            local b2 = s:byte(i + 1)
            if b2 >= 0x80 and b2 <= 0xBF then
                cp, i = (b - 0xC0) * 64 + (b2 - 0x80), i + 2
            else
                i = i + 1
            end
        elseif b >= 0xE0 and b <= 0xEF and i + 2 <= len then
            local b2, b3 = s:byte(i + 1), s:byte(i + 2)
            if b2 >= 0x80 and b2 <= 0xBF and b3 >= 0x80 and b3 <= 0xBF then
                local v = (b - 0xE0) * 4096 + (b2 - 0x80) * 64 + (b3 - 0x80)
                if v >= 0x800 and (v < 0xD800 or v > 0xDFFF) then
                    cp, i = v, i + 3
                else
                    i = i + 1
                end
            else
                i = i + 1
            end
        elseif b >= 0xF0 and b <= 0xF4 and i + 3 <= len then
            local b2, b3, b4 = s:byte(i + 1), s:byte(i + 2), s:byte(i + 3)
            if b2 >= 0x80 and b2 <= 0xBF and b3 >= 0x80 and b3 <= 0xBF and b4 >= 0x80 and b4 <= 0xBF then
                local v = (b - 0xF0) * 262144 + (b2 - 0x80) * 4096 + (b3 - 0x80) * 64 + (b4 - 0x80)
                if v >= 0x10000 and v <= 0x10FFFF then
                    cp, i = v, i + 4
                else
                    i = i + 1
                end
            else
                i = i + 1
            end
        else
            i = i + 1
        end
        if cp <= 0xFFFF then
            out[#out + 1] = string.char(cp % 256, math.floor(cp / 256))
        else
            local u = cp - 0x10000
            local hi = 0xD800 + math.floor(u / 1024)
            local lo = 0xDC00 + (u % 1024)
            out[#out + 1] = string.char(hi % 256, math.floor(hi / 256), lo % 256, math.floor(lo / 256))
        end
    end
    return table.concat(out)
end

local B64 = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"
local function b64_encode(data)
    if love and love.data and love.data.encode then
        return love.data.encode("string", "base64", data)
    end
    local out = {}
    for i = 1, #data, 3 do
        local a, b, c = data:byte(i, i + 2)
        local n = a * 65536 + (b or 0) * 256 + (c or 0)
        out[#out + 1] = B64:sub(math.floor(n / 262144) % 64 + 1, math.floor(n / 262144) % 64 + 1)
            .. B64:sub(math.floor(n / 4096) % 64 + 1, math.floor(n / 4096) % 64 + 1)
            .. (b and B64:sub(math.floor(n / 64) % 64 + 1, math.floor(n / 64) % 64 + 1) or "=")
            .. (c and B64:sub(n % 64 + 1, n % 64 + 1) or "=")
    end
    return table.concat(out)
end

local function build_win_filter(filter_label, patterns)
    if not filter_label or not patterns then return "All files (*.*)|*.*" end
    local semis = tostring(patterns):gsub("%s+", ";")
    return tostring(filter_label) .. " (" .. semis .. ")|" .. semis .. "|All files (*.*)|*.*"
end

local function run_powershell_dialog(ps_script)
    -- Base64 UTF-16LE -EncodedCommand bypasses cmd.exe quoting/metacharacter/%ENV% parsing completely
    local encoded = b64_encode(utf8_to_utf16le(ps_script))
    local cmd = "powershell -NoProfile -NonInteractive -WindowStyle Hidden -Sta -EncodedCommand " .. encoded
    local f = io.popen(cmd, "r")
    if not f then
        return nil, "Failed to launch Windows file dialog (drag-and-drop files onto window instead)"
    end
    local raw = (f:read("*a") or ""):gsub("[\r\n]+$", "")
    f:close()
    if raw == "" then return nil, nil end
    return raw, nil
end

local function shell_quote(s)
    return "'" .. tostring(s):gsub("'", "'\\''") .. "'"
end

local function has_executable(name)
    local f = io.popen("command -v " .. shell_quote(name) .. " >/dev/null 2>&1 && printf yes || printf no", "r")
    if not f then return false end
    local out = f:read("*a") or ""
    f:close()
    return out:match("yes") ~= nil
end

function Dialogs.detect_backend()
    if has_executable("zenity") then return "zenity" end
    if has_executable("kdialog") then return "kdialog" end
    if has_executable("yad") then return "yad" end
    if has_executable("qarma") then return "qarma" end
    return nil
end

-- Execute a dialog command, capturing stdout and exact shell exit code portably across LuaJIT/Lua 5.1+
-- Returns: (path_or_nil, err_or_nil)
--   * Exit 0 with non-empty path -> (path, nil)
--   * Exit 1 or 5 (user cancelled/closed dialog) -> (nil, nil)
--   * Missing binary (127) or unexpected error -> (nil, actionable error string)
local function run_dialog_cmd(cmd)
    local env_prefix = ""
    if os.getenv("APPDIR") then
        local orig_ld = os.getenv("UNDITHERED_ORIG_LD_LIBRARY_PATH") or ""
        if orig_ld == "" then
            env_prefix = "env -u LD_LIBRARY_PATH "
        else
            env_prefix = "LD_LIBRARY_PATH=" .. shell_quote(orig_ld) .. " "
        end
    end
    local wrapped = env_prefix .. cmd .. " 2>/dev/null; printf '\\n__UNDITHERED_EXIT:%d' \"$?\""
    local f = io.popen(wrapped, "r")
    if not f then
        return nil, "Failed to spawn file dialog process"
    end
    local raw = f:read("*a") or ""
    f:close()

    local body, code_str = raw:match("^(.*)\n__UNDITHERED_EXIT:(%d+)$")
    local exit_code = tonumber(code_str)
    if not exit_code then
        -- Fallback if output had no leading newline before marker
        body, code_str = raw:match("^(.*)__UNDITHERED_EXIT:(%d+)$")
        exit_code = tonumber(code_str) or -1
    end
    body = (body or ""):gsub("[\r\n]+$", "")

    if exit_code == 0 then
        if body == "" then return nil, nil end
        return body, nil
    elseif exit_code == 1 or exit_code == 5 or exit_code == 252 then
        -- Standard cancel / Escape / window close across zenity, kdialog, yad, qarma
        return nil, nil
    elseif exit_code == 127 then
        return nil, "No Linux file dialog found (install zenity or kdialog, or drag-and-drop files onto window)"
    else
        return nil, "File dialog failed (exit " .. tostring(exit_code) .. "); drag-and-drop files onto window instead"
    end
end

local MISSING_MSG = "No Linux file dialog found (install zenity or kdialog, or drag-and-drop files onto window)"

-- Expand lowercase extension globs (e.g. "*.gif") to include uppercase ("*.gif *.GIF") for case-sensitive Linux file dialogs
local function expand_case_patterns(patterns)
    if not patterns then return "*" end
    local out, seen = {}, {}
    for tok in tostring(patterns):gmatch("%S+") do
        if not seen[tok] then
            seen[tok] = true
            out[#out + 1] = tok
        end
        local ext = tok:match("^%*%.([a-z0-9]+)$")
        if ext then
            local up = "*." .. ext:upper()
            if not seen[up] then
                seen[up] = true
                out[#out + 1] = up
            end
        end
    end
    return table.concat(out, " ")
end

local function build_kdialog_filter(filter_label, patterns)
    if not filter_label or not patterns then return "*" end
    return expand_case_patterns(patterns) .. "|" .. filter_label .. "\n*|All files"
end

function Dialogs.open_file(title, filter_label, patterns)
    if is_windows() then
        local flt = build_win_filter(filter_label, patterns)
        local script = "Add-Type -AssemblyName System.Windows.Forms; "
            .. "$d = New-Object System.Windows.Forms.OpenFileDialog; "
            .. "$d.Title = " .. ps_quote(title or "Open File") .. "; "
            .. "$d.Filter = " .. ps_quote(flt) .. "; "
            .. "if ($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) { Write-Output $d.FileName }"
        return run_powershell_dialog(script)
    end
    local backend = Dialogs.detect_backend()
    if not backend then return nil, MISSING_MSG end

    local t = shell_quote(title or "Open File")
    if backend == "zenity" or backend == "yad" or backend == "qarma" then
        local filter_arg = ""
        if filter_label and patterns then
            filter_arg = " --file-filter=" .. shell_quote(filter_label .. " | " .. expand_case_patterns(patterns)) .. " --file-filter='All files | *'"
        end
        return run_dialog_cmd(backend .. " --file-selection --title=" .. t .. filter_arg)
    elseif backend == "kdialog" then
        local flt = shell_quote(build_kdialog_filter(filter_label, patterns))
        return run_dialog_cmd("kdialog --title " .. t .. " --getopenfilename . " .. flt)
    end
    return nil, MISSING_MSG
end

function Dialogs.save_file(title, default_name, filter_label, patterns)
    if is_windows() then
        local flt = build_win_filter(filter_label, patterns)
        local script = "Add-Type -AssemblyName System.Windows.Forms; "
            .. "$d = New-Object System.Windows.Forms.SaveFileDialog; "
            .. "$d.Title = " .. ps_quote(title or "Save File") .. "; "
            .. "$d.Filter = " .. ps_quote(flt) .. "; "
            .. (default_name and ("$d.FileName = " .. ps_quote(default_name) .. "; ") or "")
            .. "if ($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) { Write-Output $d.FileName }"
        return run_powershell_dialog(script)
    end
    local backend = Dialogs.detect_backend()
    if not backend then return nil, MISSING_MSG end

    local t = shell_quote(title or "Save File")
    if backend == "zenity" or backend == "yad" or backend == "qarma" then
        local filter_arg = ""
        if filter_label and patterns then
            filter_arg = " --file-filter=" .. shell_quote(filter_label .. " | " .. patterns) .. " --file-filter='All files | *'"
        end
        local name_arg = default_name and (" --filename=" .. shell_quote(default_name)) or ""
        return run_dialog_cmd(backend .. " --file-selection --save --confirm-overwrite --title=" .. t .. name_arg .. filter_arg)
    elseif backend == "kdialog" then
        local raw_start = (default_name and default_name ~= "") and default_name or "."
        if raw_start:sub(1, 1) == "-" then raw_start = "./" .. raw_start end
        local start_path = shell_quote(raw_start)
        local flt = shell_quote(build_kdialog_filter(filter_label, patterns))
        return run_dialog_cmd("kdialog --title " .. t .. " --getsavefilename -- " .. start_path .. " " .. flt)
    end
    return nil, MISSING_MSG
end

function Dialogs.select_directory(title)
    if is_windows() then
        local script = "Add-Type -AssemblyName System.Windows.Forms; "
            .. "$d = New-Object System.Windows.Forms.FolderBrowserDialog; "
            .. "$d.Description = " .. ps_quote(title or "Select Folder") .. "; "
            .. "if ($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) { Write-Output $d.SelectedPath }"
        return run_powershell_dialog(script)
    end
    local backend = Dialogs.detect_backend()
    if not backend then return nil, MISSING_MSG end

    local t = shell_quote(title or "Select Folder")
    if backend == "zenity" or backend == "yad" or backend == "qarma" then
        return run_dialog_cmd(backend .. " --file-selection --directory --title=" .. t)
    elseif backend == "kdialog" then
        return run_dialog_cmd("kdialog --title " .. t .. " --getexistingdirectory .")
    end
    return nil, MISSING_MSG
end

function Dialogs.is_video_path(path)
    local ext = (path:match("%.([^%.]+)$") or ""):lower()
    return ext == "mp4" or ext == "mkv" or ext == "mov" or ext == "webm"
        or ext == "avi" or ext == "m4v" or ext == "flv" or ext == "gif"
end

function Dialogs.is_palette_path(path)
    local ext = (path:match("%.([^%.]+)$") or ""):lower()
    return ext == "gpl" or ext == "hex" or ext == "pal"
end

function Dialogs.is_preset_path(path)
    local ext = (path:match("%.([^%.]+)$") or ""):lower()
    return ext == "json"
end

function Dialogs.is_project_path(path)
    local ext = (path:match("%.([^%.]+)$") or ""):lower()
    return ext == "dith" or ext == "undither"
end

function Dialogs.is_image_path(path)
    local ext = (path:match("%.([^%.]+)$") or ""):lower()
    return ext == "png" or ext == "jpg" or ext == "jpeg" or ext == "webp" or ext == "bmp" or ext == "tga" or ext == "hdr" or ext == "exr"
end

function Dialogs.is_audio_path(path)
    local ext = (path:match("%.([^%.]+)$") or ""):lower()
    return ext == "wav" or ext == "mp3" or ext == "flac" or ext == "ogg" or ext == "m4a"
end

return Dialogs
