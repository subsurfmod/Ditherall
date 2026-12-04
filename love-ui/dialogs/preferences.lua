-- Application Preferences Dialog (Studio Redesign Part I §10, ST-10, PREF-01..02)
-- Strictly separated from `.dith` project settings so changing preferences NEVER dirties or mutates open projects!
local UI = require("lib.ui")

local PrefsDialog = {}

PrefsDialog.open = false
PrefsDialog.category = "appearance"
PrefsDialog.search = ""
PrefsDialog.draft = nil

local CATEGORIES = {
    { id = "general",    label = "General" },
    { id = "appearance", label = "Appearance" },
    { id = "editor",     label = "Editor" },
    { id = "animation",  label = "Animation" },
    { id = "playback",   label = "Playback" },
    { id = "recovery",   label = "Saving & Recovery" },
    { id = "export",     label = "Export Defaults" },
    { id = "shortcuts",  label = "Shortcuts" },
}

local function deepcopy(v)
    if type(v) ~= "table" then return v end
    local t = {}
    for k, val in pairs(v) do t[k] = deepcopy(val) end
    return t
end

function PrefsDialog.show(current_prefs)
    PrefsDialog.draft = deepcopy(current_prefs or {})
    PrefsDialog.draft.general    = PrefsDialog.draft.general    or {}
    PrefsDialog.draft.appearance = PrefsDialog.draft.appearance or {}
    PrefsDialog.draft.editor     = PrefsDialog.draft.editor     or {}
    PrefsDialog.draft.animation  = PrefsDialog.draft.animation  or {}
    PrefsDialog.draft.playback   = PrefsDialog.draft.playback   or {}
    PrefsDialog.draft.recovery   = PrefsDialog.draft.recovery   or {}
    PrefsDialog.draft.export     = PrefsDialog.draft.export     or {}
    PrefsDialog.draft.shortcuts  = PrefsDialog.draft.shortcuts  or {}
    PrefsDialog.open = true
end

function PrefsDialog.close(orig_prefs)
    PrefsDialog.open = false
    if orig_prefs and orig_prefs.appearance then
        UI.apply_theme(orig_prefs.appearance.theme, orig_prefs.appearance.high_contrast)
    end
    if UI.focused_input_id == "prefs_search" then UI.focused_input_id = nil end
end

local function matches_q(q, txt)
    if not q or q == "" then return true end
    return tostring(txt):lower():find(q:lower(), 1, true) ~= nil
end

function PrefsDialog.draw(W, H, state, dispatch)
    if not PrefsDialog.open or not PrefsDialog.draft then return false end
    local d = PrefsDialog.draft

    love.graphics.setColor(0, 0, 0, 0.60)
    love.graphics.rectangle("fill", 0, 0, W, H)

    local mw = math.min(760, W - 40)
    local mh = math.min(540, H - 56)
    local mx = math.floor((W - mw) * 0.5)
    local my = math.floor((H - mh) * 0.5)

    UI.set_color(UI.theme.bg)
    love.graphics.rectangle("fill", mx, my, mw, mh)
    UI.solid_rect_outline(mx, my, mw, mh, UI.theme.border_solid)

    -- Header
    love.graphics.setFont(UI.fonts.md)
    UI.set_color(UI.theme.text)
    love.graphics.print("PREFERENCES  (Application-Wide · Does Not Mutate Open Project)", mx + 14, my + 12)
    UI.text_box("prefs_search", PrefsDialog.search, "Search settings…", mx + mw - 220, my + 8, 206, 26)
    UI.dotted_hline(mx, my + 42, mw)

    -- Left category sidebar
    local nav_w = 176
    local body_y = my + 44
    local body_h = mh - 92
    UI.set_color(UI.theme.surface)
    love.graphics.rectangle("fill", mx + 1, body_y, nav_w, body_h)
    UI.dotted_vline(mx + nav_w, body_y, body_h)

    local ny = body_y + 10
    for _, cat in ipairs(CATEGORIES) do
        local act = (PrefsDialog.category == cat.id)
        if UI.button("pcat_" .. cat.id, cat.label, mx + 8, ny, nav_w - 16, 28, { active = act, font = UI.fonts.xs }) then
            PrefsDialog.category = cat.id
        end
        ny = ny + 32
    end

    -- Right settings pane
    local px = mx + nav_w + 18
    local pw = mw - nav_w - 34
    local py = body_y + 14
    local q = PrefsDialog.search

    UI.set_clip(mx + nav_w + 2, body_y, mw - nav_w - 4, body_h)

    local cat = PrefsDialog.category
    if cat == "general" then
        if matches_q(q, "startup welcome last project blank") then
            local v, ch, hh = UI.switcher("pg_start", "On Startup", {
                { value = "welcome", label = "Welcome Screen" },
                { value = "last_project", label = "Reopen Last Project" },
                { value = "blank_image", label = "Blank Image" },
            }, d.general.startup or "welcome", px, py, pw)
            if ch then d.general.startup = v end
            py = py + hh + 6
        end
        if matches_q(q, "recent projects limit count") then
            local v, ch, hh = UI.slider("pg_rec", "Recent Projects Limit", d.general.recent_limit or 15, 5, 40, px, py, pw, { int = true, default = 15 })
            if ch then d.general.recent_limit = math.floor(v) end
            py = py + hh + 6
        end
        if matches_q(q, "confirm quit unsaved") then
            local v, ch, hh = UI.toggle("pg_quit", "Prompt Before Closing Unsaved Project", d.general.confirm_on_quit ~= false, px, py, pw)
            if ch then d.general.confirm_on_quit = v end
            py = py + hh + 4
        end
        if matches_q(q, "tips hints") then
            local v, ch, hh = UI.toggle("pg_tips", "Show Interactive Tooltips", d.general.show_tips ~= false, px, py, pw)
            if ch then d.general.show_tips = v end
            py = py + hh + 4
        end

    elseif cat == "appearance" then
        if matches_q(q, "theme dark terminal light color") then
            local v, ch, hh = UI.switcher("pa_theme", "Studio Color Theme (Live Preview)", {
                { value = "dark",     label = "Dark Archival" },
                { value = "terminal", label = "Phosphor Terminal" },
                { value = "light",    label = "Light Studio" },
            }, d.appearance.theme or "dark", px, py, pw)
            if ch then
                d.appearance.theme = v
                UI.apply_theme(v, d.appearance.high_contrast)
            end
            py = py + hh + 8
        end
        if matches_q(q, "scale font size dpi") then
            local v, ch, hh = UI.slider("pa_scale", "UI Scale (Logical)", d.appearance.ui_scale or 1.0, 0.75, 2.0, px, py, pw, { step = 0.05, default = 1.0, suffix = "x" })
            if ch then d.appearance.ui_scale = v end
            py = py + hh + 6
        end
        if matches_q(q, "high contrast border") then
            local v, ch, hh = UI.toggle("pa_hc", "High Contrast Borders", d.appearance.high_contrast == true, px, py, pw)
            if ch then
                d.appearance.high_contrast = v
                UI.apply_theme(d.appearance.theme or "dark", v)
            end
            py = py + hh + 4
        end
        if matches_q(q, "compact spacing dense") then
            local v, ch, hh = UI.toggle("pa_cmp", "Compact Inspector Spacing", d.appearance.compact_spacing == true, px, py, pw)
            if ch then d.appearance.compact_spacing = v end
            py = py + hh + 4
        end

    elseif cat == "editor" then
        if matches_q(q, "still image duration seconds") then
            local v, ch, hh = UI.slider("pe_still", "Default Still Clip Duration", d.editor.default_still_seconds or 5.0, 1.0, 30.0, px, py, pw, { step = 0.5, default = 5.0, suffix = " s" })
            if ch then d.editor.default_still_seconds = v end
            py = py + hh + 6
        end
        if matches_q(q, "fps framerate rational") then
            local v, ch, hh = UI.switcher("pe_fps", "Default Sequence Frame Rate", {
                { value = "24/1", label = "24 fps" },
                { value = "30000/1001", label = "29.97" },
                { value = "30/1", label = "30 fps" },
                { value = "60/1", label = "60 fps" },
            }, d.editor.default_fps_rational or "30/1", px, py, pw)
            if ch then d.editor.default_fps_rational = v end
            py = py + hh + 6
        end
        if matches_q(q, "snap tolerance pixels magnetic") then
            local v, ch, hh = UI.slider("pe_snap", "Timeline Snap Tolerance", d.editor.snap_tolerance_px or 10, 2, 32, px, py, pw, { int = true, default = 10, suffix = " px" })
            if ch then d.editor.snap_tolerance_px = math.floor(v) end
            py = py + hh + 6
        end
        if matches_q(q, "link audio import waveform") then
            local v, ch, hh = UI.toggle("pe_link", "Auto-Link Video & Audio on Import", d.editor.link_audio_on_import ~= false, px, py, pw)
            if ch then d.editor.link_audio_on_import = v end
            py = py + hh + 4
            local wv, wch, whh = UI.toggle("pe_wave", "Show Timeline Audio Waveforms", d.editor.show_waveforms ~= false, px, py, pw)
            if wch then d.editor.show_waveforms = wv end
            py = py + whh + 4
        end

    elseif cat == "animation" then
        if matches_q(q, "easing default keyframe") then
            local v, ch, hh = UI.switcher("pan_ease", "Default Keyframe Interpolation", {
                { value = "Linear", label = "Linear" },
                { value = "EaseInOut", label = "Easy Ease" },
                { value = "EaseOut", label = "Ease Out" },
                { value = "Step", label = "Hold" },
            }, d.animation.default_easing or "EaseInOut", px, py, pw)
            if ch then d.animation.default_easing = v end
            py = py + hh + 6
        end
        if matches_q(q, "loop duration seconds") then
            local v, ch, hh = UI.slider("pan_dur", "Default Seamless Loop Length", d.animation.default_loop_seconds or 5.0, 1.0, 30.0, px, py, pw, { step = 0.5, default = 5.0, suffix = " s" })
            if ch then d.animation.default_loop_seconds = v end
            py = py + hh + 6
        end
        local lv, lch, lhh = UI.toggle("pan_loop", "Loop Work Area by Default", d.animation.loop_preview_default ~= false, px, py, pw)
        if lch then d.animation.loop_preview_default = lv end
        py = py + lhh + 4
        local av, ach, ahh = UI.toggle("pan_auto", "Auto-Key Enabled by Default", d.animation.auto_key_default == true, px, py, pw)
        if ach then d.animation.auto_key_default = av end
        py = py + ahh + 4

    elseif cat == "playback" then
        local v, ch, hh = UI.switcher("ppb_q", "Preview Proxy Resolution", {
            { value = "auto", label = "Auto" },
            { value = "full", label = "Full" },
            { value = "half", label = "Half (1/2)" },
            { value = "quarter", label = "Quarter (1/4)" },
        }, d.playback.preview_quality or "auto", px, py, pw)
        if ch then d.playback.preview_quality = v end
        py = py + hh + 6
        local hv, hch, hhh = UI.toggle("ppb_hud", "Show Render Performance HUD", d.playback.show_perf_hud == true, px, py, pw)
        if hch then d.playback.show_perf_hud = hv end
        py = py + hhh + 4

    elseif cat == "recovery" then
        local av, ach, ahh = UI.toggle("pr_en", "Enable Automatic Crash Recovery Snapshots", d.recovery.autosave_enabled ~= false, px, py, pw)
        if ach then d.recovery.autosave_enabled = av end
        py = py + ahh + 6
        local iv, ich, ihh = UI.slider("pr_int", "Autosave Interval", d.recovery.interval_seconds or 180, 15, 600, px, py, pw, { int = true, default = 180, suffix = " s" })
        if ich then d.recovery.interval_seconds = math.floor(iv) end
        py = py + ihh + 6
        local rv, rch, rhh = UI.slider("pr_ret", "Snapshots Kept per Session (Exact)", d.recovery.retention_count or 20, 1, 50, px, py, pw, { int = true, default = 20 })
        if rch then d.recovery.retention_count = math.floor(rv) end
        py = py + rhh + 6
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_muted)
        love.graphics.print("Autosaves write to XDG_STATE_HOME/undithered/recovery/ and NEVER overwrite manual .dith saves.", px, py + 4)

    elseif cat == "export" then
        local v, ch, hh = UI.switcher("pex_img", "Default Still Image Format", {
            { value = "png",  label = "PNG (Lossless)" },
            { value = "jpeg", label = "JPEG" },
            { value = "webp", label = "WebP" },
        }, d.export.default_image_format or "png", px, py, pw)
        if ch then d.export.default_image_format = v end
        py = py + hh + 8
        local vv, vch, vhh = UI.switcher("pex_vid", "Default Video Profile", {
            { value = "web_h264", label = "Web MP4" },
            { value = "high444_h264", label = "Sharp 4:4:4" },
            { value = "pixel_perfect_master_ffv1", label = "FFV1 Master" },
            { value = "gif_loop", label = "GIF Loop" },
        }, d.export.default_video_profile or "web_h264", px, py, pw)
        if vch then d.export.default_video_profile = vv end
        py = py + vhh + 8
        local hw, hch, hhh = UI.switcher("pex_hw", "Hardware Encoder Policy", {
            { value = "auto", label = "Auto (NVENC -> x264)" },
            { value = "cpu",  label = "Force CPU x264" },
        }, d.export.hardware_encoder or "auto", px, py, pw)
        if hch then d.export.hardware_encoder = hw end

    elseif cat == "shortcuts" then
        local v, ch, hh = UI.switcher("psk_prof", "Keyboard Shortcut Profile", {
            { value = "default",       label = "Undithered Default" },
            { value = "kdenlive",      label = "Kdenlive Editorial" },
            { value = "after_effects", label = "After Effects Motion" },
        }, d.shortcuts.profile or "default", px, py, pw)
        if ch then d.shortcuts.profile = v end
        py = py + hh + 10
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_dim)
        local legend = {
            "Ctrl+K        Command Palette        Ctrl+S / Shift+S   Save / Save As (.dith)",
            "Ctrl+Z / Y    Undo / Redo            Ctrl+E             Deliver / Export Screen",
            "Space / J K L Play / Shuttle         Left / Right       Step 1 Frame",
            "V / X (or C)  Select / Razor Tool    I / O              Mark Work Area / Source",
            "U             Reveal Animated Props  F9                 Easy Ease Selected Keys",
            "0 / 1 / \\     Fit / 1:1 / Compare    Ctrl+,             Preferences",
        }
        for _, line in ipairs(legend) do
            love.graphics.print(line, px, py)
            py = py + 20
        end
    end

    UI.set_clip()

    -- Footer Bar: Restore Category Defaults | Cancel | Save & Apply
    local fy = my + mh - 46
    UI.dotted_hline(mx, fy, mw)
    if UI.button("p_reset_cat", "Restore Category Defaults", mx + 14, fy + 9, 200, 28, { font = UI.fonts.xs, align = "center" }) then
        dispatch("prefs.reset_category", PrefsDialog.category)
    end
    if UI.button("p_cancel", "Cancel", mx + mw - 216, fy + 9, 92, 28, { font = UI.fonts.xs, align = "center" }) then
        PrefsDialog.close(state.prefs)
    end
    if UI.button("p_apply", "Apply & Save", mx + mw - 116, fy + 9, 104, 28, { primary = true, font = UI.fonts.xs, align = "center" }) then
        PrefsDialog.open = false
        if UI.focused_input_id == "prefs_search" then UI.focused_input_id = nil end
        dispatch("prefs.save", d)
    end
    return true
end

function PrefsDialog.handle_text(t)
    if PrefsDialog.open and UI.focused_input_id == "prefs_search" then
        PrefsDialog.search = PrefsDialog.search .. t
        return true
    end
    return false
end

function PrefsDialog.handle_key(key, orig_prefs)
    if not PrefsDialog.open then return false end
    if key == "escape" then
        PrefsDialog.close(orig_prefs)
        return true
    elseif UI.focused_input_id == "prefs_search" and key == "backspace" then
        PrefsDialog.search = UI.utf8_pop(PrefsDialog.search)
        return true
    end
    return false
end

return PrefsDialog
