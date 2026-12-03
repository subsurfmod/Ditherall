-- Native Linux file dialogs via zenity (fallback kdialog)
local Dialogs = {}

local function shell_quote(s)
    return "'" .. tostring(s):gsub("'", "'\\''") .. "'"
end

local function run_cmd(cmd)
    local f = io.popen(cmd .. " 2>/dev/null", "r")
    if not f then return nil end
    local out = f:read("*a")
    f:close()
    if not out then return nil end
    out = out:gsub("[\r\n]+$", "")
    if out == "" then return nil end
    return out
end

function Dialogs.open_file(title, filter_label, patterns)
    local filter_arg = ""
    if filter_label and patterns then
        filter_arg = " --file-filter=" .. shell_quote(filter_label .. " | " .. patterns) .. " --file-filter='All files | *'"
    end
    local res = run_cmd("zenity --file-selection --title=" .. shell_quote(title or "Open File") .. filter_arg)
    if res then return res end
    return nil
end

function Dialogs.save_file(title, default_name, filter_label, patterns)
    local filter_arg = ""
    if filter_label and patterns then
        filter_arg = " --file-filter=" .. shell_quote(filter_label .. " | " .. patterns) .. " --file-filter='All files | *'"
    end
    local name_arg = default_name and (" --filename=" .. shell_quote(default_name)) or ""
    local res = run_cmd("zenity --file-selection --save --confirm-overwrite --title=" .. shell_quote(title or "Save File") .. name_arg .. filter_arg)
    if res then return res end
    return nil
end

function Dialogs.select_directory(title)
    return run_cmd("zenity --file-selection --directory --title=" .. shell_quote(title or "Select Folder"))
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
    return ext == "undither"
end

return Dialogs
