-- Application Preferences Dialog (Studio Redesign Part I §10, ST-10, PREF-01..02, UX-38, UX-46)
-- Strictly separated from `.dith` project settings so changing preferences NEVER dirties or mutates open projects!
-- Snapshots original prefs on open: live-previews theme/scale while open; Cancel/Esc restores snapshot cleanly.
local UI = require("lib.ui")

local PrefsDialog = {}

PrefsDialog.open = false
PrefsDialog.category = "appearance"
PrefsDialog.search = ""
PrefsDialog.draft = nil
PrefsDialog.snapshot = nil
PrefsDialog.scroll = 0
PrefsDialog._max_scroll = 0
PrefsDialog.nav_scroll = 0
PrefsDialog._nav_max_scroll = 0
PrefsDialog._body_rect = nil
PrefsDialog._pending_scale = nil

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

local SCALE_CHIPS = {
    { value = 0.75, label = "75%" },
    { value = 1.00, label = "100%" },
    { value = 1.25, label = "125%" },
    { value = 1.50, label = "150%" },
    { value = 2.00, label = "200%" },
}

local function deepcopy(v)
    if type(v) ~= "table" then return v end
    local t = {}
    for k, val in pairs(v) do t[k] = deepcopy(val) end
    return t
end

local function apply_appearance_live(prefs)
    if not prefs then return end
    if prefs.general then
        UI.show_tips = (prefs.general.show_tips ~= false)
    end
    local app = prefs.appearance
    if app then
        UI.apply_theme(app.theme or "dark", app.high_contrast == true)
        UI.set_scale(app.ui_scale or 1.0)
        UI.compact_spacing = (app.compact_spacing == true)
        UI.reduce_motion = (app.reduce_motion == true)
    end
end

function PrefsDialog.show(current_prefs)
    PrefsDialog.snapshot = deepcopy(current_prefs or {})
    PrefsDialog.draft = deepcopy(current_prefs or {})
    PrefsDialog.draft.general    = PrefsDialog.draft.general    or {}
    PrefsDialog.draft.appearance = PrefsDialog.draft.appearance or {}
    PrefsDialog.draft.editor     = PrefsDialog.draft.editor     or {}
    PrefsDialog.draft.animation  = PrefsDialog.draft.animation  or {}
    PrefsDialog.draft.playback   = PrefsDialog.draft.playback   or {}
    PrefsDialog.draft.recovery   = PrefsDialog.draft.recovery   or {}
    PrefsDialog.draft.export     = PrefsDialog.draft.export     or {}
    PrefsDialog.draft.shortcuts  = PrefsDialog.draft.shortcuts  or {}
    PrefsDialog.scroll = 0
    PrefsDialog.nav_scroll = 0
    PrefsDialog._pending_scale = nil
    PrefsDialog.open = true
end

function PrefsDialog.close(orig_prefs)
    PrefsDialog.open = false
    PrefsDialog._pending_scale = nil
    local restore = PrefsDialog.snapshot or orig_prefs
    if restore then
        apply_appearance_live(restore)
    end
    PrefsDialog.snapshot = nil
    PrefsDialog.draft = nil
    if UI.focused_input_id == "prefs_search" then UI.focused_input_id = nil end
end

local function matches_q(q, txt)
    if not q or q == "" then return true end
    return tostring(txt):lower():find(q:lower(), 1, true) ~= nil
end

function PrefsDialog.draw(W, H, state, dispatch)
    if not PrefsDialog.open or not PrefsDialog.draft then return false end
    local d = PrefsDialog.draft

    -- Apply deferred slider scale preview cleanly on mouse release
    if PrefsDialog._pending_scale ~= nil and not UI.down then
        UI.set_scale(PrefsDialog._pending_scale)
        PrefsDialog._pending_scale = nil
    end

    -- Backdrop dim & scroll blocker (z = 110)
    love.graphics.setColor(0, 0, 0, 0.60)
    love.graphics.rectangle("fill", 0, 0, W, H)
    UI.register_scroll_region("prefs_backdrop", 0, 0, W, H, 110, function() return true end)

    local mw = math.min(780, math.max(300, W - 28))
    local mh = math.min(540, math.max(240, H - 36))
    local mx = math.floor((W - mw) * 0.5)
    local my = math.floor((H - mh) * 0.5)

    UI.set_color(UI.theme.bg)
    love.graphics.rectangle("fill", mx, my, mw, mh)
    UI.solid_rect_outline(mx, my, mw, mh, UI.theme.border_solid)

    -- Header (responsive for 150%/200% scale)
    local search_w = math.min(206, math.max(108, math.floor(mw * 0.30)))
    love.graphics.setFont(UI.fonts.md)
    UI.set_color(UI.theme.text)
    local hdr_txt = (mw < 620) and "PREFERENCES" or "PREFERENCES  (Application-Wide · Does Not Mutate Open Project)"
    love.graphics.print(UI.truncate(UI.fonts.md, hdr_txt, math.max(0, mw - search_w - 38)), mx + 14, my + 12)
    local _, cleared = UI.text_box("prefs_search", PrefsDialog.search, "Search settings…", mx + mw - search_w - 14, my + 8, search_w, 26, {
        on_change = function(nv)
            PrefsDialog.search = nv
            PrefsDialog.scroll = 0
        end,
    })
    if cleared then
        PrefsDialog.search = ""
        PrefsDialog.scroll = 0
    end
    UI.dotted_hline(mx, my + 42, mw)

    -- Left category sidebar (scrollable at 200% scale)
    local nav_w = math.min(176, math.max(106, math.floor(mw * 0.25)))
    local body_y = my + 44
    local body_h = math.max(80, mh - 92)
    UI.set_color(UI.theme.surface)
    love.graphics.rectangle("fill", mx + 1, body_y, nav_w, body_h)
    UI.dotted_vline(mx + nav_w, body_y, body_h)

    UI.register_scroll_region("prefs_nav", mx + 1, body_y, nav_w - 1, body_h, 120, function(dy)
        PrefsDialog.nav_scroll = math.max(0, math.min(PrefsDialog._nav_max_scroll or 0, (PrefsDialog.nav_scroll or 0) - dy * 30))
        return true
    end)

    UI.push_clip(mx + 1, body_y, nav_w - 1, body_h)
    local ny0 = body_y + 8
    local ny = ny0 - (PrefsDialog.nav_scroll or 0)
    local cat_h = 26
    for _, cat in ipairs(CATEGORIES) do
        local act = (PrefsDialog.category == cat.id)
        if UI.button("pcat_" .. cat.id, UI.truncate(UI.fonts.xs, cat.label, math.max(0, nav_w - 34)), mx + 8, ny, nav_w - 18, cat_h, { active = act, font = UI.fonts.xs }) then
            PrefsDialog.category = cat.id
            PrefsDialog.scroll = 0
        end
        ny = ny + cat_h + 4
    end
    local nav_content_h = (ny + (PrefsDialog.nav_scroll or 0)) - ny0 + 12
    UI.pop_clip()
    PrefsDialog._nav_max_scroll = math.max(0, nav_content_h - body_h)
    local ns_nav = UI.draw_scrollbar("prefs_nav_sb", mx + 1, body_y, nav_w - 1, body_h, PrefsDialog.nav_scroll, nav_content_h)
    PrefsDialog.nav_scroll = math.max(0, math.min(PrefsDialog._nav_max_scroll, ns_nav))

    -- Right settings pane (high-z scroll region z=120 + scrollbar so 100% reachable at 200% scale!)
    local body_x = mx + nav_w + 2
    local body_w = math.max(120, mw - nav_w - 4)
    local px = body_x + 12
    local pw = math.max(100, body_w - 28)
    local py0 = body_y + 10
    local py = py0 - (PrefsDialog.scroll or 0)
    local q = PrefsDialog.search

    PrefsDialog._body_rect = { x = body_x, y = body_y, w = body_w, h = body_h }
    UI.register_scroll_region("prefs_body", body_x, body_y, body_w, body_h, 120, function(dy)
        PrefsDialog.scroll = math.max(0, math.min(PrefsDialog._max_scroll or 0, (PrefsDialog.scroll or 0) - dy * 34))
        return true
    end)

    UI.push_clip(body_x, body_y, body_w, body_h)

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
            local v, ch, hh = UI.slider("pg_rec", "Recent Projects Limit", d.general.recent_limit or 15, 5, 50, px, py, pw, { int = true, default = 15 })
            if ch then d.general.recent_limit = math.floor(v) end
            py = py + hh + 6
        end
        if matches_q(q, "confirm quit unsaved") then
            local v, ch, hh = UI.toggle("pg_quit", "Prompt Before Closing Unsaved Project", d.general.confirm_on_quit ~= false, px, py, pw)
            if ch then d.general.confirm_on_quit = v end
            py = py + hh + 4
        end
        if matches_q(q, "tips hints tooltips") then
            local v, ch, hh = UI.toggle("pg_tips", "Show Interactive Tooltips", d.general.show_tips ~= false, px, py, pw)
            if ch then
                d.general.show_tips = v
                UI.show_tips = v
            end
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
                UI.apply_theme(v, d.appearance.high_contrast == true)
            end
            py = py + hh + 8
        end
        if matches_q(q, "scale font size dpi zoom") then
            local cur_s = d.appearance.ui_scale or 1.0
            local v, ch, hh, _, _, num_com = UI.slider("pa_scale", "UI Scale (Live Preview)", cur_s, 0.75, 2.0, px, py, pw, { step = 0.05, default = 1.0, suffix = "x" })
            if ch then
                d.appearance.ui_scale = v
                if num_com or not UI.down then
                    UI.set_scale(v)
                    PrefsDialog._pending_scale = nil
                else
                    PrefsDialog._pending_scale = v
                end
            end
            py = py + hh + 4
            -- Quick live-preview scale chips
            local sx = px
            for _, sc in ipairs(SCALE_CHIPS) do
                local sw = UI.fonts.xs:getWidth(sc.label) + 12
                if sx > px and sx + sw > px + pw then
                    sx = px
                    py = py + 24
                end
                local is_act = math.abs((d.appearance.ui_scale or 1.0) - sc.value) < 0.02
                if UI.button("pa_sc_" .. sc.label, sc.label, sx, py, sw, 20, { active = is_act, ghost = not is_act, font = UI.fonts.xs, align = "center" }) then
                    d.appearance.ui_scale = sc.value
                    UI.set_scale(sc.value)
                    PrefsDialog._pending_scale = nil
                end
                sx = sx + sw + 4
            end
            py = py + 28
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
            if ch then
                d.appearance.compact_spacing = v
                UI.compact_spacing = v
            end
            py = py + hh + 4
        end
        if matches_q(q, "reduce motion accessibility animation") then
            local v, ch, hh = UI.toggle("pa_rmot", "Reduce UI Motion (Static Caret)", d.appearance.reduce_motion == true, px, py, pw)
            if ch then
                d.appearance.reduce_motion = v
                UI.reduce_motion = v
            end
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
        local ginfo = state.gpu_info or {}
        if matches_q(q, "gpu hardware acceleration render engine software cpu vulkan adapter rescan") then
            local active_is_gpu = (ginfo.active_backend == "gpu")
            local badge_text = active_is_gpu
                and ("ACTIVE: GPU  ·  " .. tostring(ginfo.active_adapter or "GPU") .. " (" .. tostring(ginfo.active_api or "Vulkan") .. ")")
                or ("ACTIVE: SOFTWARE  ·  " .. tostring(ginfo.active_adapter or "CPU (Rayon)"))
            local rescan_w = 88
            local badge_w = math.max(120, pw - rescan_w - 6)
            UI.set_color(active_is_gpu and UI.theme.accent_bg or UI.theme.surface_hi)
            love.graphics.rectangle("fill", px, py, badge_w, 26)
            UI.set_color(active_is_gpu and UI.theme.accent or UI.theme.text_muted)
            love.graphics.rectangle("fill", px, py, 3, 26)
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(active_is_gpu and UI.theme.accent or UI.theme.text)
            love.graphics.print(UI.truncate(UI.fonts.xs, badge_text, badge_w - 16), px + 10, py + 6)
            if UI.button("ppb_gpu_rescan", "Rescan GPUs", px + badge_w + 6, py, rescan_w, 26, {
                ghost = true, font = UI.fonts.xs, align = "center",
                tooltip = "Re-probe Vulkan/DX12/Metal/OpenGL adapters on this machine",
            }) then
                dispatch("prefs.rescan_gpu", {})
            end
            py = py + 31

            local diag = tostring(ginfo.diagnostics or "")
            if diag ~= "" then
                love.graphics.setFont(UI.fonts.xs)
                UI.set_color(active_is_gpu and UI.theme.text_muted or (UI.theme.warn or UI.theme.text_dim))
                local _, dlines = UI.fonts.xs:getWrap(diag, math.max(80, pw - 4))
                love.graphics.printf(diag, px + 2, py, math.max(80, pw - 4), "left")
                py = py + math.max(1, #dlines) * (UI.fonts.xs:getHeight() + 2) + 6
            else
                py = py + 3
            end

            local rv, rch, rhh = UI.switcher("ppb_backend", "Render Engine (Live Compute Acceleration)", {
                { value = "auto",     label = "Auto (GPU)" },
                { value = "gpu",      label = "GPU Accelerated" },
                { value = "software", label = "Software (CPU)" },
            }, d.playback.render_backend or "auto", px, py, pw)
            if rch then d.playback.render_backend = rv end
            py = py + rhh + 8

            if (d.playback.render_backend or "auto") ~= "software" then
                love.graphics.setFont(UI.fonts.xs)
                UI.set_color(UI.theme.text_dim)
                love.graphics.print(UI.truncate(UI.fonts.xs, "GPU Device (Switch GPU or Auto-Select Best Discrete GPU)", math.max(0, pw)), px, py)
                py = py + 17
                local cur_ad = d.playback.gpu_adapter or "auto"
                local ad_opts = {
                    { value = "auto", label = "Auto (Prefer Dedicated GPU)" },
                }
                local seen_keys = {}
                if type(ginfo.adapters) == "table" then
                    for _, a in ipairs(ginfo.adapters) do
                        local key = tostring(a.name or "") .. "|" .. tostring(a.backend or "") .. "|" .. tostring(a.driver or "")
                        if a.is_hardware and a.name and not seen_keys[key] then
                            seen_keys[key] = true
                            local kind_tag = tostring(a.device_type or "GPU")
                            local drv_tag = (a.driver and a.driver ~= "") and (" · " .. tostring(a.driver)) or ""
                            local err_tag = (a.init_error and a.init_error ~= "") and " [!]" or ""
                            ad_opts[#ad_opts + 1] = {
                                value = a.name,
                                label = a.name .. "  [" .. kind_tag .. " · " .. tostring(a.backend or "") .. drv_tag .. "]" .. err_tag,
                            }
                        end
                    end
                end
                for idx, opt in ipairs(ad_opts) do
                    local is_sel = (cur_ad == opt.value)
                    if UI.button("ppb_gpu_" .. idx, UI.truncate(UI.fonts.xs, (is_sel and "[*] " or "[ ] ") .. opt.label, pw - 16), px, py, pw, 24, {
                        active = is_sel,
                        font = UI.fonts.xs,
                        align = "left",
                    }) then
                        d.playback.gpu_adapter = opt.value
                    end
                    py = py + 28
                end
                py = py + 4
            else
                love.graphics.setFont(UI.fonts.xs)
                UI.set_color(UI.theme.text_muted)
                local msg = "Software mode runs all dithering and FX on multi-threaded CPU (Rayon) without GPU compute."
                local _, lines = UI.fonts.xs:getWrap(msg, pw)
                love.graphics.printf(msg, px, py, pw, "left")
                py = py + math.max(1, #lines) * (UI.fonts.xs:getHeight() + 2) + 8
            end
        end

        if matches_q(q, "preview proxy resolution quality half quarter") then
            local v, ch, hh = UI.switcher("ppb_q", "Preview Proxy Resolution", {
                { value = "auto", label = "Auto" },
                { value = "full", label = "Full" },
                { value = "half", label = "Half (1/2)" },
                { value = "quarter", label = "Quarter (1/4)" },
            }, d.playback.preview_quality or "auto", px, py, pw)
            if ch then d.playback.preview_quality = v end
            py = py + hh + 6
        end
        if matches_q(q, "hud performance fps timing") then
            local hv, hch, hhh = UI.toggle("ppb_hud", "Show Render Performance HUD", d.playback.show_perf_hud == true, px, py, pw)
            if hch then d.playback.show_perf_hud = hv end
            py = py + hhh + 4
        end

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
        local msg = "Autosaves write to XDG_STATE_HOME/undithered/recovery/ and NEVER overwrite manual .dith saves."
        local _, lines = UI.fonts.xs:getWrap(msg, pw)
        love.graphics.printf(msg, px, py + 4, pw, "left")
        py = py + 4 + math.max(1, #lines) * (UI.fonts.xs:getHeight() + 2) + 8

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
        local hw, hch, hhh = UI.switcher("pex_hw", "Video Hardware / Software Encoder", {
            { value = "auto", label = "Auto (GPU NVENC -> x264)" },
            { value = "cpu",  label = "Software Encoding (CPU x264)" },
        }, d.export.hardware_encoder or "auto", px, py, pw)
        if hch then d.export.hardware_encoder = hw end
        py = py + hhh + 8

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
        local prof = d.shortcuts.profile or "default"
        local legend
        if prof == "kdenlive" then
            legend = {
                { "S / X",            "Select / Razor Tool" },
                { "Shift+R",          "Split Clip at Playhead" },
                { "I / O",            "Mark Work Area In/Out" },
                { "Space / J K L",    "Play / Shuttle" },
                { "Ctrl+K",           "Command Palette" },
                { "Ctrl+S / Shift+S", "Save / Save As (.dith)" },
                { "Ctrl+Z / Y",       "Undo / Redo" },
                { "Ctrl+E",           "Deliver / Export Screen" },
                { "U",                "Toggle Animated Only" },
                { "0 / 1 / \\",       "Fit / 1:1 / Compare" },
            }
        elseif prof == "after_effects" then
            legend = {
                { "V / Ctrl+Sh+D",    "Select / Split Layer" },
                { "B / N",            "Mark Work Area In/Out" },
                { "U",                "Toggle Animated Only" },
                { "Space / J K L",    "Play / Shuttle" },
                { "Ctrl+K",           "Command Palette" },
                { "Ctrl+S / Shift+S", "Save / Save As (.dith)" },
                { "Ctrl+Z / Y",       "Undo / Redo" },
                { "Ctrl+E",           "Deliver / Export Screen" },
                { "0 / 1 / \\",       "Fit / 1:1 / Compare" },
                { "Ctrl+,",           "Preferences" },
            }
        else
            legend = {
                { "Ctrl+K",           "Command Palette" },
                { "Ctrl+S / Shift+S", "Save / Save As (.dith)" },
                { "Ctrl+Z / Y",       "Undo / Redo" },
                { "Ctrl+E",           "Deliver / Export Screen" },
                { "Space / J K L",    "Play / Shuttle" },
                { "Left / Right",     "Step 1 Frame" },
                { "V / X (or C)",     "Select / Razor Tool" },
                { "S",                "Split Clip at Playhead" },
                { "I / O",            "Mark Work Area In/Out" },
                { "U",                "Toggle Animated Only" },
                { "0 / 1 / \\",       "Fit / 1:1 / Compare" },
                { "Ctrl+,",           "Preferences" },
            }
        end
        local f_xs = UI.fonts.xs
        if pw >= 520 then
            local col_w = math.floor((pw - 12) * 0.5)
            local key_w = 116
            local desc_w = math.max(0, col_w - key_w - 4)
            for i = 1, #legend, 2 do
                local a = legend[i]
                local b = legend[i + 1]
                UI.set_color(UI.theme.text)
                love.graphics.print(UI.truncate(f_xs, a[1], key_w - 4), px, py)
                UI.set_color(UI.theme.text_dim)
                love.graphics.print(UI.truncate(f_xs, a[2], desc_w), px + key_w, py)
                if b then
                    local cx2 = px + col_w + 12
                    UI.set_color(UI.theme.text)
                    love.graphics.print(UI.truncate(f_xs, b[1], key_w - 4), cx2, py)
                    UI.set_color(UI.theme.text_dim)
                    love.graphics.print(UI.truncate(f_xs, b[2], desc_w), cx2 + key_w, py)
                end
                py = py + 19
            end
        else
            local key_w = 116
            local desc_w = math.max(0, pw - key_w)
            for _, item in ipairs(legend) do
                UI.set_color(UI.theme.text)
                love.graphics.print(UI.truncate(f_xs, item[1], key_w - 4), px, py)
                UI.set_color(UI.theme.text_dim)
                love.graphics.print(UI.truncate(f_xs, item[2], desc_w), px + key_w, py)
                py = py + 19
            end
        end
    end

    local content_h = (py + (PrefsDialog.scroll or 0)) - py0 + 16
    UI.pop_clip()

    PrefsDialog._max_scroll = math.max(0, content_h - body_h)
    local ns_body = UI.draw_scrollbar("prefs_body_sb", body_x, body_y, body_w, body_h, PrefsDialog.scroll, content_h)
    PrefsDialog.scroll = math.max(0, math.min(PrefsDialog._max_scroll, ns_body))

    -- Footer Bar: Restore Category Defaults | Cancel | Apply & Save
    local fy = my + mh - 46
    UI.dotted_hline(mx, fy, mw)
    local f_xs = UI.fonts.xs
    local app_need = f_xs:getWidth("Apply & Save") + 20
    local can_need = f_xs:getWidth("Cancel") + 20
    local app_w = math.max(app_need, math.min(116, math.floor(mw * 0.18)))
    local can_w = math.max(can_need, math.min(92, math.floor(mw * 0.14)))
    if app_w + can_w + 44 + 80 > mw then
        local avail_ftr = math.max(120, mw - 44)
        app_w = math.floor(avail_ftr * 0.36)
        can_w = math.floor(avail_ftr * 0.28)
    end
    local max_rst_w = math.max(76, mw - app_w - can_w - 44)
    local full_rst_lbl = "Restore Category Defaults"
    local short_rst_lbl = "Reset Defaults"
    local full_rst_need = f_xs:getWidth(full_rst_lbl) + 20
    local short_rst_need = f_xs:getWidth(short_rst_lbl) + 20
    local rst_lbl, rst_w
    if full_rst_need <= max_rst_w then
        rst_lbl = full_rst_lbl
        rst_w = math.min(max_rst_w, math.max(full_rst_need, math.min(210, math.floor(mw * 0.32))))
    else
        rst_lbl = short_rst_lbl
        rst_w = math.min(max_rst_w, math.max(math.min(short_rst_need, max_rst_w), math.min(130, math.floor(mw * 0.28))))
    end
    if UI.button("p_reset_cat", rst_lbl, mx + 14, fy + 9, rst_w, 28, { font = f_xs, align = "center" }) then
        dispatch("prefs.reset_category", PrefsDialog.category)
    end
    if UI.button("p_cancel", "Cancel", mx + mw - app_w - can_w - 22, fy + 9, can_w, 28, { font = f_xs, align = "center" }) then
        PrefsDialog.close(state.prefs)
        return true
    end
    if UI.button("p_apply", "Apply & Save", mx + mw - app_w - 14, fy + 9, app_w, 28, { primary = true, font = f_xs, align = "center" }) then
        local to_save = d
        PrefsDialog.open = false
        PrefsDialog.snapshot = nil
        PrefsDialog.draft = nil
        PrefsDialog._pending_scale = nil
        if UI.focused_input_id == "prefs_search" then UI.focused_input_id = nil end
        dispatch("prefs.save", to_save)
        return true
    end
    return true
end

function PrefsDialog.on_wheel(wy)
    if not PrefsDialog.open or not PrefsDialog._body_rect then return false end
    local r = PrefsDialog._body_rect
    if UI.in_rect(r.x, r.y, r.w, r.h) then
        PrefsDialog.scroll = math.max(0, math.min(PrefsDialog._max_scroll or 0, (PrefsDialog.scroll or 0) - wy * 34))
        return true
    end
    return false
end

function PrefsDialog.handle_text(t)
    if PrefsDialog.open and UI.focused_input_id == "prefs_search" then
        PrefsDialog.search = UI.text_edit_insert("prefs_search", PrefsDialog.search, t)
        PrefsDialog.scroll = 0
        return true
    end
    return false
end

function PrefsDialog.handle_key(key, orig_prefs)
    if not PrefsDialog.open then return false end
    if UI.focused_input_id == "prefs_search" then
        local ns, handled, submitted, cancelled = UI.text_edit_key("prefs_search", PrefsDialog.search, key)
        if ns ~= PrefsDialog.search then
            PrefsDialog.search = ns
            PrefsDialog.scroll = 0
        end
        if submitted then
            UI.focused_input_id = nil
            return true
        end
        if cancelled then
            UI.focused_input_id = nil
            return true
        end
        if handled then return true end
    end
    if key == "escape" then
        PrefsDialog.close(orig_prefs)
        return true
    end
    -- Swallow all background shortcuts while Preferences modal is open (UX-41)
    return true
end

return PrefsDialog
