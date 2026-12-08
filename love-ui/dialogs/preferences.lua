-- Full 15-Category Application Preferences Dialog (Studio Redesign Part I §10 + Full Pro Suite)
-- Strictly separated from `.dith` project settings so changing preferences NEVER dirties open projects.
-- Snapshots original prefs on open: live-previews theme/accent/scale/audio while open; Cancel/Esc restores cleanly.
local UI      = require("lib.ui")
local Dialogs = require("lib.dialogs")

local PrefsDialog = {}

PrefsDialog.open = false
PrefsDialog.category = "audio"
PrefsDialog.search = ""
PrefsDialog.draft = nil
PrefsDialog.snapshot = nil
PrefsDialog.scroll = 0
PrefsDialog._max_scroll = 0
PrefsDialog.nav_scroll = 0
PrefsDialog._nav_max_scroll = 0
PrefsDialog._body_rect = nil
PrefsDialog._pending_scale = nil
PrefsDialog._rebinding_action = nil
PrefsDialog._rebind_conflict = nil
PrefsDialog._report_copied_until = 0

local CATEGORIES = {
    { id = "audio",      label = "Audio Hardware" },
    { id = "general",    label = "General" },
    { id = "appearance", label = "Appearance & Layout" },
    { id = "gpu",        label = "Video & GPU" },
    { id = "cache",      label = "Memory & Cache" },
    { id = "playback",   label = "Playback & Preview" },
    { id = "editor",     label = "Timeline & Editing" },
    { id = "viewer",     label = "Viewer & Guides" },
    { id = "animation",  label = "Animation & Curves" },
    { id = "effects",    label = "Effects & Glitch" },
    { id = "media",      label = "Media & Color" },
    { id = "recovery",   label = "Saving & Recovery" },
    { id = "export",     label = "Export Defaults" },
    { id = "shortcuts",  label = "Shortcuts & Input" },
    { id = "tools",      label = "Tools & Diagnostics" },
}

local SCALE_CHIPS = {
    { value = 0.75, label = "75%" },
    { value = 1.00, label = "100%" },
    { value = 1.25, label = "125%" },
    { value = 1.50, label = "150%" },
    { value = 2.00, label = "200%" },
}

local CLIP_COLOR_PALETTE = {
    { 36, 178, 152 }, { 66, 135, 245 }, { 156, 98, 240 }, { 230, 76, 118 },
    { 238, 168, 48 }, { 82, 198, 108 }, { 236, 112, 70 }, { 118, 134, 158 },
}

local CLIP_COLOR_KINDS = {
    { key = "video",      label = "Video Clips",       def = { 66, 135, 245 } },
    { key = "image",      label = "Image Clips",       def = { 36, 178, 152 } },
    { key = "audio",      label = "Audio Clips",       def = { 82, 198, 108 } },
    { key = "adjustment", label = "Adjustment Layers", def = { 238, 168, 48 } },
    { key = "text",       label = "Text Clips",        def = { 236, 112, 70 } },
    { key = "precomp",    label = "Pre-Comps",         def = { 156, 98, 240 } },
    { key = "null",       label = "Null Objects",      def = { 118, 134, 158 } },
}

local SHORTCUT_ACTIONS = {
    { id = "playback.toggle",        label = "Play / Pause",            def = "space" },
    { id = "playback.shuttle_rev",   label = "Shuttle Reverse (J)",     def = "j" },
    { id = "playback.shuttle_stop",  label = "Shuttle Stop (K)",        def = "k" },
    { id = "playback.shuttle_fwd",   label = "Shuttle Forward (L)",     def = "l" },
    { id = "playback.step_prev",     label = "Step 1 Frame Back",       def = "left" },
    { id = "playback.step_next",     label = "Step 1 Frame Forward",    def = "right" },
    { id = "timeline.tool_select",   label = "Select Tool",             def = "v" },
    { id = "timeline.tool_razor",    label = "Razor / Blade Tool",      def = "c" },
    { id = "timeline.split",         label = "Split Clip at Playhead",  def = "s" },
    { id = "timeline.mark_in",       label = "Mark Work Area In",       def = "i" },
    { id = "timeline.mark_out",      label = "Mark Work Area Out",      def = "o" },
    { id = "timeline.add_marker",    label = "Add Timeline Marker",     def = "m" },
    { id = "timeline.duplicate",     label = "Duplicate Clip(s)",       def = "ctrl+d" },
    { id = "timeline.precompose",    label = "Precompose Selected",     def = "ctrl+shift+c" },
    { id = "timeline.toggle_enable", label = "Enable / Disable Clip",   def = "shift+e" },
    { id = "keyframes.easy_ease",    label = "Easy Ease Keyframes",     def = "f9" },
    { id = "keyframes.animated_only",label = "Toggle Animated Props",   def = "u" },
    { id = "edit.undo",              label = "Undo",                    def = "ctrl+z" },
    { id = "edit.redo",              label = "Redo",                    def = "ctrl+y" },
    { id = "project.save",           label = "Save Project (.dith)",    def = "ctrl+s" },
    { id = "delivery.open",          label = "Deliver / Export Modal",  def = "ctrl+e" },
    { id = "palette.open",           label = "Command Palette",         def = "ctrl+k" },
    { id = "prefs.open",             label = "Preferences",             def = "ctrl+," },
    { id = "view.fit",               label = "Viewer Fit to Window",    def = "0" },
    { id = "view.actual",            label = "Viewer 100% (1:1)",       def = "1" },
    { id = "view.compare",           label = "Toggle Split Compare",    def = "\\" },
}

local PROFILE_DEFAULTS = {
    kdenlive      = { ["timeline.tool_select"] = "s", ["timeline.tool_razor"] = "x", ["timeline.split"] = "shift+r" },
    after_effects = { ["timeline.split"] = "ctrl+shift+d", ["timeline.mark_in"] = "b", ["timeline.mark_out"] = "n" },
    premiere      = { ["timeline.tool_razor"] = "c", ["timeline.split"] = "ctrl+k", ["timeline.mark_in"] = "i", ["timeline.mark_out"] = "o" },
    resolve       = { ["timeline.tool_select"] = "a", ["timeline.tool_razor"] = "b", ["timeline.split"] = "ctrl+b" },
}

local function deepcopy(v)
    if type(v) ~= "table" then return v end
    local t = {}
    for k, val in pairs(v) do t[k] = deepcopy(val) end
    return t
end

local function ensure_sections(p)
    p.audio      = p.audio      or {}
    p.general    = p.general    or {}
    p.appearance = p.appearance or {}
    p.appearance.clip_colors = p.appearance.clip_colors or {}
    p.gpu        = p.gpu        or {}
    p.cache      = p.cache      or {}
    p.playback   = p.playback   or {}
    p.editor     = p.editor     or {}
    p.viewer     = p.viewer     or {}
    p.animation  = p.animation  or {}
    p.effects    = p.effects    or {}
    p.media      = p.media      or {}
    p.recovery   = p.recovery   or {}
    p.export     = p.export     or {}
    p.shortcuts  = p.shortcuts  or {}
    p.shortcuts.custom_bindings = p.shortcuts.custom_bindings or {}
    p.tools      = p.tools      or {}
    p.layout     = p.layout     or {}
    -- Sync GPU/Playback mirrors
    if p.gpu.render_backend == nil and p.playback.render_backend ~= nil then
        p.gpu.render_backend = p.playback.render_backend
    end
    if p.gpu.gpu_adapter == nil and p.playback.gpu_adapter ~= nil then
        p.gpu.gpu_adapter = p.playback.gpu_adapter
    end
    if p.gpu.thread_limit == nil and p.playback.thread_limit ~= nil then
        p.gpu.thread_limit = p.playback.thread_limit
    end
    return p
end

local function apply_appearance_live(prefs)
    if not prefs then return end
    if prefs.general then
        UI.show_tips = (prefs.general.show_tips ~= false)
        if prefs.general.tooltip_delay ~= nil then
            UI.tooltip_delay = math.max(0.0, math.min(2.0, tonumber(prefs.general.tooltip_delay) or 0.45))
        end
    end
    local app = prefs.appearance
    if app then
        UI.apply_theme(app.theme or "dark", app.high_contrast == true, app.accent_preset or "theme")
        UI.set_scale((app.ui_scale or 1.0) * (app.font_scale or 1.0))
        UI.compact_spacing = (app.compact_spacing == true)
        UI.reduce_motion = (app.reduce_motion == true)
    end
end

local function format_bytes(b)
    local n = tonumber(b) or 0
    if n >= 1024 * 1024 * 1024 then return string.format("%.2f GB", n / (1024 * 1024 * 1024)) end
    if n >= 1024 * 1024 then return string.format("%.1f MB", n / (1024 * 1024)) end
    if n >= 1024 then return string.format("%.0f KB", n / 1024) end
    return string.format("%d B", n)
end

local function section_header(title, x, y, w)
    love.graphics.setFont(UI.fonts.xs)
    UI.set_color(UI.theme.accent or UI.theme.text)
    love.graphics.print(UI.truncate(UI.fonts.xs, title:upper(), math.max(20, w)), x, y)
    UI.dotted_hline(x, y + 15, w)
    return y + 22
end

local function draw_path_row(id, label, val, default_hint, is_file, x, y, w, on_set, dispatch)
    love.graphics.setFont(UI.fonts.xs)
    UI.set_color(UI.theme.text_dim)
    love.graphics.print(UI.truncate(UI.fonts.xs, label, w), x, y)
    y = y + 16
    local clear_w = 46
    local browse_w = 64
    local box_w = math.max(60, w - browse_w - clear_w - 8)
    UI.set_color(UI.theme.surface)
    love.graphics.rectangle("fill", x, y, box_w, 24)
    UI.solid_rect_outline(x, y, box_w, 24, UI.theme.border_dotted)
    local disp = (val and val ~= "") and val or ("(" .. (default_hint or "Default") .. ")")
    UI.set_color((val and val ~= "") and UI.theme.text or UI.theme.text_muted)
    love.graphics.print(UI.truncate(UI.fonts.xs, disp, math.max(20, box_w - 10)), x + 5, y + 5)
    if UI.button(id .. "_br", "Browse", x + box_w + 4, y, browse_w, 24, { font = UI.fonts.xs, align = "center" }) then
        local picked, err
        if is_file then
            picked, err = Dialogs.open_file("Select " .. label, "All Files", "*")
        else
            picked, err = Dialogs.select_directory("Select " .. label)
        end
        if err then
            dispatch("ui.notify_err", err)
        elseif picked and picked ~= "" then
            on_set(picked)
        end
    end
    if UI.button(id .. "_cl", "Reset", x + box_w + browse_w + 8, y, clear_w, 24, { ghost = true, font = UI.fonts.xs, align = "center", disabled = (val == nil or val == "") }) then
        on_set("")
    end
    return y + 30
end

local function get_action_binding(shortcuts_tbl, act)
    local cb = shortcuts_tbl and shortcuts_tbl.custom_bindings
    if cb and cb[act.id] and cb[act.id] ~= "" then
        return cb[act.id], true
    end
    local prof = (shortcuts_tbl and shortcuts_tbl.profile) or "default"
    local pmap = PROFILE_DEFAULTS[prof]
    if pmap and pmap[act.id] then
        return pmap[act.id], false
    end
    return act.def, false
end

function PrefsDialog.show(current_prefs, initial_category)
    PrefsDialog.snapshot = ensure_sections(deepcopy(current_prefs or {}))
    PrefsDialog.draft = ensure_sections(deepcopy(current_prefs or {}))
    if initial_category and initial_category ~= "" then
        PrefsDialog.category = initial_category
    end
    PrefsDialog.scroll = 0
    PrefsDialog.nav_scroll = 0
    PrefsDialog._pending_scale = nil
    PrefsDialog._rebinding_action = nil
    PrefsDialog._rebind_conflict = nil
    PrefsDialog.open = true
end

function PrefsDialog.close(orig_prefs)
    PrefsDialog.open = false
    PrefsDialog._pending_scale = nil
    PrefsDialog._rebinding_action = nil
    PrefsDialog._rebind_conflict = nil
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
    local d = ensure_sections(PrefsDialog.draft)

    if PrefsDialog._pending_scale ~= nil and not UI.down then
        UI.set_scale(PrefsDialog._pending_scale * (d.appearance.font_scale or 1.0))
        PrefsDialog._pending_scale = nil
    end

    -- Modal backdrop & scroll blocker
    love.graphics.setColor(0, 0, 0, 0.64)
    love.graphics.rectangle("fill", 0, 0, W, H)
    UI.register_scroll_region("prefs_backdrop", 0, 0, W, H, 110, function() return true end)

    local mw = math.min(940, math.max(340, W - 28))
    local mh = math.min(640, math.max(280, H - 32))
    local mx = math.floor((W - mw) * 0.5)
    local my = math.floor((H - mh) * 0.5)

    UI.set_color(UI.theme.bg)
    love.graphics.rectangle("fill", mx, my, mw, mh)
    UI.solid_rect_outline(mx, my, mw, mh, UI.theme.border_solid)

    -- Header + Global Search Box
    local search_w = math.min(230, math.max(112, math.floor(mw * 0.28)))
    love.graphics.setFont(UI.fonts.md)
    UI.set_color(UI.theme.text)
    local hdr_txt = (mw < 640) and "PREFERENCES" or "PREFERENCES  (Application-Wide · Full Control)"
    love.graphics.print(UI.truncate(UI.fonts.md, hdr_txt, math.max(0, mw - search_w - 38)), mx + 14, my + 11)
    local _, cleared = UI.text_box("prefs_search", PrefsDialog.search, "Search all settings…", mx + mw - search_w - 14, my + 8, search_w, 26, {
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

    -- Left 15-category sidebar
    local min_nav_w = 136
    for _, cat in ipairs(CATEGORIES) do
        local cw_cat = UI.button_width(cat.label, UI.fonts.xs, 20) + 14
        if cw_cat > min_nav_w then min_nav_w = cw_cat end
    end
    local nav_w = math.min(math.max(182, math.floor(mw * 0.26)), math.max(min_nav_w, math.floor(mw * 0.22)))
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
    local cat_h = 25
    for _, cat in ipairs(CATEGORIES) do
        local act = (PrefsDialog.category == cat.id)
        if UI.button("pcat_" .. cat.id, cat.label, mx + 7, ny, nav_w - 16, cat_h, { active = act, font = UI.fonts.xs }) then
            PrefsDialog.category = cat.id
            PrefsDialog.scroll = 0
            PrefsDialog._rebinding_action = nil
        end
        ny = ny + cat_h + 3
    end
    local nav_content_h = (ny + (PrefsDialog.nav_scroll or 0)) - ny0 + 12
    UI.pop_clip()
    PrefsDialog._nav_max_scroll = math.max(0, nav_content_h - body_h)
    local ns_nav = UI.draw_scrollbar("prefs_nav_sb", mx + 1, body_y, nav_w - 1, body_h, PrefsDialog.nav_scroll, nav_content_h)
    PrefsDialog.nav_scroll = math.max(0, math.min(PrefsDialog._nav_max_scroll, ns_nav))

    -- Right settings pane
    local body_x = mx + nav_w + 2
    local body_w = math.max(140, mw - nav_w - 4)
    local px = body_x + 12
    local pw = math.max(110, body_w - 28)
    local py0 = body_y + 10
    local py = py0 - (PrefsDialog.scroll or 0)
    local q = PrefsDialog.search or ""
    local searching_all = (q ~= "")

    PrefsDialog._body_rect = { x = body_x, y = body_y, w = body_w, h = body_h }
    UI.register_scroll_region("prefs_body", body_x, body_y, body_w, body_h, 120, function(dy)
        PrefsDialog.scroll = math.max(0, math.min(PrefsDialog._max_scroll or 0, (PrefsDialog.scroll or 0) - dy * 36))
        return true
    end)

    UI.push_clip(body_x, body_y, body_w, body_h)

    local function show_cat(id)
        return searching_all or (PrefsDialog.category == id)
    end
    local function mq(tags)
        return matches_q(q, tags)
    end

    local cstats = state.cache_stats or {}
    local ainfo  = state.audio_info or {}
    local ginfo  = state.gpu_info or {}

    -- =========================================================================
    -- 1. AUDIO HARDWARE & MONITORING
    -- =========================================================================
    if show_cat("audio") then
        local a = d.audio
        if mq("audio device output speaker headphone pipewire pulseaudio alsa backend test rescan") then
            py = section_header("Audio Output Device & Driver", px, py, pw)

            local is_live = (ainfo.active == true)
            local badge_txt = is_live
                and string.format("ACTIVE: %s  (%s · %d Hz · %d smp · %.1f ms)", tostring(ainfo.active_device or "Default"), tostring(ainfo.active_driver or "sdl2"), tonumber(ainfo.sample_rate) or 48000, tonumber(ainfo.buffer_size) or 1024, tonumber(ainfo.latency_ms) or 21.3)
                or ("AUDIO INACTIVE" .. (ainfo.last_error and (" · " .. tostring(ainfo.last_error)) or " · Click Test or Apply"))
            local btn_r = 166
            local badge_w = math.max(100, pw - btn_r - 8)
            UI.set_color(is_live and UI.theme.accent_bg or UI.theme.surface_hi)
            love.graphics.rectangle("fill", px, py, badge_w, 26)
            UI.set_color(is_live and UI.theme.accent or UI.theme.warn)
            love.graphics.rectangle("fill", px, py, 3, 26)
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(is_live and UI.theme.accent or UI.theme.text)
            love.graphics.print(UI.truncate(UI.fonts.xs, badge_txt, badge_w - 14), px + 8, py + 6)

            if UI.button("paud_rescan", "Rescan", px + badge_w + 4, py, 74, 26, { ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Re-probe PipeWire / PulseAudio / ALSA / OS audio devices" }) then
                dispatch("prefs.rescan_audio", a)
            end
            if UI.button("paud_test", "Test Output", px + badge_w + 82, py, 88, 26, { primary = true, font = UI.fonts.xs, align = "center", tooltip = "Play -18 dBFS Stereo Left -> Right -> Center test chime" }) then
                dispatch("prefs.test_audio", a)
            end
            py = py + 32

            -- Live Stereo L/R output meter preview
            local ml = math.max(0, math.min(1, tonumber(ainfo.meter_l) or 0))
            local mr = math.max(0, math.min(1, tonumber(ainfo.meter_r) or 0))
            UI.set_color(UI.theme.surface)
            love.graphics.rectangle("fill", px, py, pw, 12)
            UI.set_color(UI.theme.accent or { 0.2, 0.85, 0.55, 1 })
            love.graphics.rectangle("fill", px + 1, py + 1, math.floor((pw - 2) * ml), 4)
            love.graphics.rectangle("fill", px + 1, py + 7, math.floor((pw - 2) * mr), 4)
            py = py + 18

            local bv, bch, bhh = UI.switcher("paud_be", "Audio Engine / Backend", {
                { value = "auto",       label = "Auto" },
                { value = "pipewire",   label = "PipeWire" },
                { value = "pulseaudio", label = "PulseAudio" },
                { value = "alsa",       label = "ALSA" },
                { value = "jack",       label = "JACK" },
                { value = "disabled",   label = "Disabled" },
            }, a.backend or "auto", px, py, pw)
            if bch then
                a.backend = bv
                dispatch("prefs.preview_audio", a)
            end
            py = py + bhh + 6

            -- Live Output Device Radio List
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.text_dim)
            love.graphics.print("Output Device (Click to Hot-Switch Live)", px, py)
            py = py + 16
            local dev_opts = { { value = "default", label = "System Default Output" } }
            for _, dn in ipairs(ainfo.output_devices or {}) do
                dev_opts[#dev_opts + 1] = { value = dn, label = dn }
            end
            local cur_dev = a.output_device or "default"
            for idx, opt in ipairs(dev_opts) do
                local is_sel = (cur_dev == opt.value)
                if UI.button("paud_odev_" .. idx, (is_sel and "[*] " or "[ ] ") .. opt.label, px, py, pw, 23, {
                    active = is_sel, font = UI.fonts.xs, align = "left", allow_truncate = true, tooltip = opt.label,
                }) then
                    a.output_device = opt.value
                    dispatch("prefs.preview_audio", a)
                end
                py = py + 26
            end
            py = py + 4

            -- Input Device dropdown (for Audio-Reactive Labs)
            local in_opts = { { value = "default", label = "System Default Input / Loopback" } }
            for _, dn in ipairs(ainfo.input_devices or {}) do
                in_opts[#in_opts + 1] = { value = dn, label = dn }
            end
            local iv, ich, ihh = UI.select_list("paud_idev", "Audio Input Device (Audio-Reactive Labs)", in_opts, a.input_device or "default", px, py, pw)
            if ich then a.input_device = iv end
            py = py + ihh + 6
        end

        if mq("audio sample rate buffer latency sync offset ms") then
            py = section_header("Latency, Sample Rate & A/V Sync", px, py, pw)
            local srv, srch, srhh = UI.switcher("paud_sr", "Sample Rate", {
                { value = 44100, label = "44.1 kHz" },
                { value = 48000, label = "48 kHz (Standard)" },
                { value = 96000, label = "96 kHz" },
            }, tonumber(a.sample_rate) or 48000, px, py, pw)
            if srch then a.sample_rate = srv; dispatch("prefs.preview_audio", a) end
            py = py + srhh + 6

            local bfv, bfch, bfhh = UI.switcher("paud_buf", "Audio Buffer Size (Lower = Less Latency)", {
                { value = 256,  label = "256" },
                { value = 512,  label = "512" },
                { value = 1024, label = "1024" },
                { value = 2048, label = "2048" },
                { value = 4096, label = "4096" },
            }, tonumber(a.buffer_size) or 1024, px, py, pw)
            if bfch then a.buffer_size = bfv; dispatch("prefs.preview_audio", a) end
            py = py + bfhh + 6

            local avv, avch, avhh = UI.slider("paud_sync", "A/V Sync Latency Offset (Bluetooth / HDMI)", a.av_sync_offset_ms or 0, -500, 500, px, py, pw, { int = true, default = 0, suffix = " ms" })
            if avch then a.av_sync_offset_ms = math.floor(avv) end
            py = py + avhh + 8
        end

        if mq("audio volume gain dim mute focus channel stereo mono scrub shuttle pitch meter limiter cache") then
            py = section_header("Monitoring, Scrubbing & Safety", px, py, pw)
            local vv, vch, vhh = UI.slider("paud_vol", "Master Monitor Volume", a.master_volume_db or 0.0, -60.0, 6.0, px, py, pw, { step = 0.5, default = 0.0, suffix = " dB" })
            if vch then a.master_volume_db = vv end
            py = py + vhh + 4
            local dm, dch, dhh = UI.toggle("paud_dim", "Dim Monitor Output", a.dim_enabled == true, px, py, pw)
            if dch then a.dim_enabled = dm end
            py = py + dhh + 4
            local dmv, dmch, dmhh = UI.slider("paud_dimdb", "Dim Attenuation Level", a.dim_db or -18.0, -36.0, -6.0, px, py, pw, { step = 1.0, default = -18.0, suffix = " dB" })
            if dmch then a.dim_db = dmv end
            py = py + dmhh + 4
            local mf, mfch, mfhh = UI.toggle("paud_mfocus", "Mute Audio When Window Loses Focus", a.mute_on_focus_lost == true, px, py, pw)
            if mfch then a.mute_on_focus_lost = mf end
            py = py + mfhh + 6

            local cm, cmch, cmhh = UI.switcher("paud_chan", "Channel Monitoring / Downmix", {
                { value = "stereo",     label = "Stereo" },
                { value = "mono",       label = "Mono Sum" },
                { value = "swap_lr",    label = "Swap L/R" },
                { value = "left_only",  label = "Left" },
                { value = "right_only", label = "Right" },
            }, a.channel_mode or "stereo", px, py, pw)
            if cmch then a.channel_mode = cm end
            py = py + cmhh + 6

            local sc, scch, schh = UI.switcher("paud_scrub", "Timeline Audio Scrubbing", {
                { value = "on",         label = "Always On" },
                { value = "shift_only", label = "Hold Shift" },
                { value = "off",        label = "Off" },
            }, a.scrub_mode or "on", px, py, pw)
            if scch then a.scrub_mode = sc end
            py = py + schh + 4
            local sm, smch, smhh = UI.slider("paud_scms", "Scrub Audio Snippet Length", a.scrub_ms or 55, 20, 120, px, py, pw, { int = true, default = 55, suffix = " ms" })
            if smch then a.scrub_ms = math.floor(sm) end
            py = py + smhh + 4

            local sh, shch, shhh = UI.toggle("paud_sh", "Play Audio During J/K/L Shuttle", a.shuttle_audio ~= false, px, py, pw)
            if shch then a.shuttle_audio = sh end
            py = py + shhh + 3
            local sh2, sh2ch, sh2hh = UI.toggle("paud_sh2", "Mute Shuttle Audio Above 2x Speed", a.shuttle_mute_above_2x ~= false, px, py, pw)
            if sh2ch then a.shuttle_mute_above_2x = sh2 end
            py = py + sh2hh + 3
            local mp, mpch, mphh = UI.toggle("paud_pitch", "Maintain Pitch When Speed-Ramped", a.maintain_pitch == true, px, py, pw)
            if mpch then a.maintain_pitch = mp end
            py = py + mphh + 6

            local ms, msch, mshh = UI.switcher("paud_mscale", "Meter Scale", {
                { value = "dbfs", label = "dBFS Digital Peak" },
                { value = "lufs", label = "LUFS Momentary" },
            }, a.meter_scale or "dbfs", px, py, pw)
            if msch then a.meter_scale = ms end
            py = py + mshh + 4
            local ph, phch, phhh = UI.slider("paud_phold", "Peak Hold Duration (0 = Infinite)", a.meter_peak_hold_sec or 1.5, 0.0, 5.0, px, py, pw, { step = 0.5, default = 1.5, suffix = " s" })
            if phch then a.meter_peak_hold_sec = ph end
            py = py + phhh + 4
            local cw, cwch, cwhh = UI.slider("paud_clip", "Clip Warning Threshold", a.clip_warn_db or -0.5, -6.0, 0.0, px, py, pw, { step = 0.1, default = -0.5, suffix = " dBFS" })
            if cwch then a.clip_warn_db = cw end
            py = py + cwhh + 4
            local sl, slch, slhh = UI.toggle("paud_lim", "Master Brickwall Safety Limiter (-0.3 dBFS)", a.safety_limiter ~= false, px, py, pw)
            if slch then a.safety_limiter = sl end
            py = py + slhh + 4
            local ac, acch, achh = UI.slider("paud_cache", "Decoded Audio PCM Cache Cap", a.cache_max_mb or 128, 32, 2048, px, py, pw, { int = true, default = 128, suffix = " MB" })
            if acch then a.cache_max_mb = math.floor(ac) end
            py = py + achh + 10
        end
    end

    -- =========================================================================
    -- 2. GENERAL & STARTUP
    -- =========================================================================
    if show_cat("general") then
        local g = d.general
        if mq("general startup welcome last project blank recent confirm quit delete tips tooltip toast undo history coalesce dialog export import preferences update updates software version release channel check download install") then
            py = section_header("Startup, Prompts & Undo", px, py, pw)
            local v, ch, hh = UI.switcher("pg_start", "On Startup", {
                { value = "welcome",      label = "Welcome Screen" },
                { value = "last_project", label = "Reopen Last" },
                { value = "blank_image",  label = "Blank Image" },
                { value = "blank_video",  label = "Blank Video" },
            }, g.startup or "welcome", px, py, pw)
            if ch then g.startup = v end
            py = py + hh + 6

            local rv, rch, rhh = UI.slider("pg_rec", "Recent Projects Limit", g.recent_limit or 15, 5, 50, px, py, pw, { int = true, default = 15 })
            if rch then g.recent_limit = math.floor(rv) end
            py = py + rhh + 4

            local qv, qch, qhh = UI.toggle("pg_quit", "Prompt Before Closing Unsaved Project", g.confirm_on_quit ~= false, px, py, pw)
            if qch then g.confirm_on_quit = qv end
            py = py + qhh + 3
            local dv, dch, dhh = UI.toggle("pg_cdel", "Confirm Before Deleting Tracks or Markers", g.confirm_delete == true, px, py, pw)
            if dch then g.confirm_delete = dv end
            py = py + dhh + 3
            local tv, tch, thh = UI.toggle("pg_tips", "Show Interactive Tooltips", g.show_tips ~= false, px, py, pw)
            if tch then g.show_tips = tv; UI.show_tips = tv end
            py = py + thh + 4

            local td, tdch, tdhh = UI.slider("pg_tdel", "Tooltip Hover Delay", g.tooltip_delay or 0.45, 0.0, 2.0, px, py, pw, { step = 0.05, default = 0.45, suffix = " s" })
            if tdch then g.tooltip_delay = td; UI.tooltip_delay = td end
            py = py + tdhh + 4
            local tst, tstch, tsthh = UI.slider("pg_toast", "Toast Notification Duration", g.toast_duration_sec or 3.0, 1.0, 10.0, px, py, pw, { step = 0.5, default = 3.0, suffix = " s" })
            if tstch then g.toast_duration_sec = tst end
            py = py + tsthh + 4

            local us, usch, ushh = UI.slider("pg_undo", "Max Undo History Steps", g.undo_max_steps or 100, 10, 500, px, py, pw, { int = true, default = 100 })
            if usch then g.undo_max_steps = math.floor(us) end
            py = py + ushh + 4
            local um, umch, umhh = UI.slider("pg_undomb", "Max Undo Memory Budget", g.undo_max_mb or 512, 64, 4096, px, py, pw, { int = true, default = 512, suffix = " MB" })
            if umch then g.undo_max_mb = math.floor(um) end
            py = py + umhh + 4
            local sc, scch, schh = UI.slider("pg_coal", "Coalesce Rapid Slider Drags", g.slider_coalesce_ms or 350, 50, 1500, px, py, pw, { int = true, default = 350, suffix = " ms" })
            if scch then g.slider_coalesce_ms = math.floor(sc) end
            py = py + schh + 4
            local nd, ndch, ndhh = UI.toggle("pg_ndlg", "Use Native OS File / Folder Dialogs", g.native_dialogs ~= false, px, py, pw)
            if ndch then g.native_dialogs = nd end
            py = py + ndhh + 6

            py = draw_path_row("pg_pdir", "Default Project Folder", g.default_project_dir, "OS Home / Documents", false, px, py, pw, function(np) g.default_project_dir = np end, dispatch)

            py = section_header("Software Updates", px, py + 4, pw)
            local upd = state and state.updater or {}
            local cur_ver = tostring(upd.current_version or "3.2.0")
            local inst_method = tostring(upd.install_method or "auto")
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.text_dim)
            love.graphics.print(
                UI.truncate(UI.fonts.xs, string.format("Installed Version: v%s  ·  Installer: %s", cur_ver, inst_method), pw),
                px, py
            )
            py = py + 18

            local ac_u, ac_uch, ac_uhh = UI.toggle("pg_auto_upd", "Check Silently for Updates on Startup", g.auto_check_updates ~= false, px, py, pw)
            if ac_uch then g.auto_check_updates = ac_u end
            py = py + ac_uhh + 4

            local uch, uch_ch, uch_hh = UI.switcher("pg_upd_ch", "Release Channel", {
                { value = "stable",     label = "Stable Releases" },
                { value = "prerelease", label = "Pre-releases" },
            }, g.update_channel or "stable", px, py, pw)
            if uch_ch then g.update_channel = uch end
            py = py + uch_hh + 6

            local upd_status_txt = tostring(upd.message or "Not checked yet this session")
            local upd_phase = tostring(upd.phase or "idle")
            local status_col = (upd_phase == "error") and UI.theme.danger
                or ((upd.update_available or upd_phase == "installed_restart_required") and UI.theme.accent or UI.theme.text_dim)
            UI.set_color(status_col)
            love.graphics.print(UI.truncate(UI.fonts.xs, upd_status_txt, pw), px, py)
            py = py + 18

            local busy_upd = (upd_phase == "checking" or upd_phase == "downloading" or upd_phase == "verifying" or upd_phase == "installing")
            local has_avail = (upd.update_available == true or upd_phase == "installed_restart_required")
            local chk_w = has_avail and math.floor((pw - 8) * 0.5) or pw
            local chk_lbl = (upd_phase == "checking") and "Checking GitHub Releases…" or "Check for Updates Now"
            if UI.button("pg_upd_chk", chk_lbl, px, py, chk_w, 25, { font = UI.fonts.xs, align = "center", disabled = busy_upd }) then
                dispatch("updater.check", { silent = false, include_prerelease = (g.update_channel == "prerelease") })
            end
            if has_avail then
                local act_lbl = (upd_phase == "installed_restart_required") and "View Restart Notice…" or ("Review & Install v" .. tostring(upd.latest_version or ""))
                if UI.button("pg_upd_open", act_lbl, px + chk_w + 8, py, pw - chk_w - 8, 25, { primary = true, font = UI.fonts.xs, align = "center" }) then
                    dispatch("updater.open")
                end
            end
            py = py + 32

            py = section_header("Preferences Backup & Reset", px, py + 4, pw)
            local bw3 = math.floor((pw - 12) / 3)
            if UI.button("pg_exp_p", "Export JSON…", px, py, bw3, 25, { font = UI.fonts.xs, align = "center" }) then
                dispatch("prefs.export_json")
            end
            if UI.button("pg_imp_p", "Import JSON…", px + bw3 + 6, py, bw3, 25, { font = UI.fonts.xs, align = "center" }) then
                dispatch("prefs.import_json")
            end
            if UI.button("pg_rst_all", "Reset All Prefs", px + (bw3 + 6) * 2, py, pw - (bw3 + 6) * 2, 25, { danger = true, font = UI.fonts.xs, align = "center" }) then
                dispatch("prefs.reset_category", "all")
            end
            py = py + 34
        end
    end

    -- =========================================================================
    -- 3. APPEARANCE, THEME & WORKSPACE LAYOUT
    -- =========================================================================
    if show_cat("appearance") then
        local ap = d.appearance
        if mq("appearance theme dark terminal light accent color scale font dpi zoom contrast compact motion vsync fps clip label layout dock window") then
            py = section_header("Theme, Accent & Scaling (Live Preview)", px, py, pw)
            local v, ch, hh = UI.switcher("pa_theme", "Studio Color Theme", {
                { value = "dark",     label = "Dark Archival" },
                { value = "terminal", label = "Phosphor Terminal" },
                { value = "light",    label = "Light Studio" },
            }, ap.theme or "dark", px, py, pw)
            if ch then ap.theme = v; apply_appearance_live(d) end
            py = py + hh + 6

            local ac, acch, achh = UI.switcher("pa_acc", "Accent Color Override", {
                { value = "theme",   label = "Theme" },
                { value = "emerald", label = "Emerald" },
                { value = "cyan",    label = "Cyan" },
                { value = "amber",   label = "Amber" },
                { value = "violet",  label = "Violet" },
                { value = "rose",    label = "Rose" },
                { value = "cobalt",  label = "Cobalt" },
            }, ap.accent_preset or "theme", px, py, pw)
            if acch then ap.accent_preset = ac; apply_appearance_live(d) end
            py = py + achh + 6

            local tb, tbch, tbhh = UI.slider("pa_tlbr", "Timeline Background Brightness", ap.timeline_brightness or 1.0, 0.60, 1.40, px, py, pw, { step = 0.05, default = 1.0, suffix = "x" })
            if tbch then ap.timeline_brightness = tb end
            py = py + tbhh + 6

            local cur_s = ap.ui_scale or 1.0
            local sv, sch, shh, _, _, num_com = UI.slider("pa_scale", "UI Scale", cur_s, 0.75, 2.0, px, py, pw, { step = 0.05, default = 1.0, suffix = "x" })
            if sch then
                ap.ui_scale = sv
                if num_com or not UI.down then
                    UI.set_scale(sv * (ap.font_scale or 1.0))
                    PrefsDialog._pending_scale = nil
                else
                    PrefsDialog._pending_scale = sv
                end
            end
            py = py + shh + 4
            local sx = px
            for _, sc in ipairs(SCALE_CHIPS) do
                local sw = UI.fonts.xs:getWidth(sc.label) + 12
                if sx > px and sx + sw > px + pw then sx = px; py = py + 23 end
                local is_act = math.abs((ap.ui_scale or 1.0) - sc.value) < 0.02
                if UI.button("pa_sc_" .. sc.label, sc.label, sx, py, sw, 20, { active = is_act, ghost = not is_act, font = UI.fonts.xs, align = "center" }) then
                    ap.ui_scale = sc.value
                    UI.set_scale(sc.value * (ap.font_scale or 1.0))
                    PrefsDialog._pending_scale = nil
                end
                sx = sx + sw + 4
            end
            py = py + 26

            local fs, fsch, fshh = UI.slider("pa_fscale", "Font Size Multiplier", ap.font_scale or 1.0, 0.85, 1.35, px, py, pw, { step = 0.05, default = 1.0, suffix = "x" })
            if fsch then ap.font_scale = fs; UI.set_scale((ap.ui_scale or 1.0) * fs) end
            py = py + fshh + 4

            local hc, hcch, hchh = UI.toggle("pa_hc", "High Contrast Borders", ap.high_contrast == true, px, py, pw)
            if hcch then ap.high_contrast = hc; apply_appearance_live(d) end
            py = py + hchh + 3
            local cmp, cmpch, cmphh = UI.toggle("pa_cmp", "Compact Inspector Spacing", ap.compact_spacing == true, px, py, pw)
            if cmpch then ap.compact_spacing = cmp; UI.compact_spacing = cmp end
            py = py + cmphh + 3
            local rm, rmch, rmhh = UI.toggle("pa_rmot", "Reduce UI Motion (Static Caret)", ap.reduce_motion == true, px, py, pw)
            if rmch then ap.reduce_motion = rm; UI.reduce_motion = rm end
            py = py + rmhh + 3
            local hd, hdch, hdhh = UI.toggle("pa_hidpi", "Enable HiDPI Awareness (Applies on Restart)", ap.hidpi == true, px, py, pw)
            if hdch then ap.hidpi = hd end
            py = py + hdhh + 6

            local vs, vsch, vshh = UI.switcher("pa_vsync", "Display VSync Mode", {
                { value = "on",       label = "VSync On" },
                { value = "adaptive", label = "Adaptive" },
                { value = "off",      label = "Off (Lowest Latency)" },
            }, ap.vsync_mode or "on", px, py, pw)
            if vsch then ap.vsync_mode = vs end
            py = py + vshh + 6

            local fc, fcch, fchh = UI.switcher("pa_fpscap", "UI Frame Rate Cap", {
                { value = 0,   label = "Unlimited" },
                { value = 30,  label = "30 fps" },
                { value = 60,  label = "60 fps" },
                { value = 120, label = "120 fps" },
            }, tonumber(ap.ui_fps_cap) or 0, px, py, pw)
            if fcch then ap.ui_fps_cap = fc end
            py = py + fchh + 8

            -- Clip Label Color Palette
            py = section_header("Default Clip Label Colors", px, py, pw)
            for _, ck in ipairs(CLIP_COLOR_KINDS) do
                local cur_c = ap.clip_colors[ck.key] or ck.def
                love.graphics.setFont(UI.fonts.xs)
                UI.set_color(UI.theme.text_dim)
                love.graphics.print(UI.truncate(UI.fonts.xs, ck.label, 128), px, py + 3)
                local swx = px + 132
                for ci, rgb in ipairs(CLIP_COLOR_PALETTE) do
                    local is_sel = (cur_c[1] == rgb[1] and cur_c[2] == rgb[2] and cur_c[3] == rgb[3])
                    if UI.color_swatch("pa_cc_" .. ck.key .. "_" .. ci, rgb, swx, py + 1, 18, 18, is_sel) then
                        ap.clip_colors[ck.key] = { rgb[1], rgb[2], rgb[3] }
                    end
                    swx = swx + 21
                end
                if UI.button("pa_cc_rst_" .. ck.key, "×", swx + 2, py, 20, 20, { ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Reset " .. ck.label .. " color" }) then
                    ap.clip_colors[ck.key] = nil
                end
                py = py + 23
            end
            py = py + 6

            -- Workspace Layout Defaults
            py = section_header("Window & Dock Layout", px, py, pw)
            local rwg, rwgch, rwghh = UI.toggle("pa_rwg", "Remember Window Size & Maximized State", d.layout.remember_window_geometry ~= false, px, py, pw)
            if rwgch then d.layout.remember_window_geometry = rwg end
            py = py + rwghh + 4
            local lw_v, lw_ch, lw_h = UI.slider("pa_ldock", "Left Dock Width", d.layout.left_dock_w or 250, 180, 480, px, py, pw, { int = true, default = 250, suffix = " px" })
            if lw_ch then d.layout.left_dock_w = math.floor(lw_v) end
            py = py + lw_h + 4
            local rw_v, rw_ch, rw_h = UI.slider("pa_rdock", "Right Inspector Width", d.layout.right_dock_w or 336, 240, 560, px, py, pw, { int = true, default = 336, suffix = " px" })
            if rw_ch then d.layout.right_dock_w = math.floor(rw_v) end
            py = py + rw_h + 4
            local tf_v, tf_ch, tf_h = UI.slider("pa_tlfrac", "Timeline Height Fraction", (d.layout.timeline_h_frac or 0.34) * 100, 20, 70, px, py, pw, { int = true, default = 34, suffix = "%" })
            if tf_ch then d.layout.timeline_h_frac = tf_v / 100.0 end
            py = py + tf_h + 10
        end
    end

    -- =========================================================================
    -- 4. VIDEO, GPU & HARDWARE ACCELERATION
    -- =========================================================================
    if show_cat("gpu") then
        local gp = d.gpu
        if mq("gpu hardware acceleration vulkan adapter decode nvdec vaapi h264 hevc vp9 av1 vram precision thread cpu priority rescan") then
            py = section_header("GPU Compute Backend & Adapter", px, py, pw)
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
            love.graphics.print(UI.truncate(UI.fonts.xs, badge_text, badge_w - 14), px + 8, py + 6)
            if UI.button("ppb_gpu_rescan", "Rescan GPUs", px + badge_w + 6, py, rescan_w, 26, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                dispatch("prefs.rescan_gpu", {})
            end
            py = py + 31

            local rv, rch, rhh = UI.switcher("ppb_backend", "Render Engine (Live Compute Acceleration)", {
                { value = "auto",     label = "Auto (GPU)" },
                { value = "gpu",      label = "GPU Forced" },
                { value = "software", label = "Software (CPU)" },
            }, gp.render_backend or "auto", px, py, pw)
            if rch then gp.render_backend = rv; d.playback.render_backend = rv end
            py = py + rhh + 6

            if (gp.render_backend or "auto") ~= "software" then
                love.graphics.setFont(UI.fonts.xs)
                UI.set_color(UI.theme.text_dim)
                love.graphics.print("GPU Adapter Selection", px, py)
                py = py + 16
                local cur_ad = gp.gpu_adapter or "auto"
                local ad_opts = { { value = "auto", label = "Auto (Prefer Dedicated GPU)" } }
                local seen_keys = {}
                for _, a in ipairs(ginfo.adapters or {}) do
                    local key = tostring(a.name or "") .. "|" .. tostring(a.backend or "")
                    if a.is_hardware and a.name and not seen_keys[key] then
                        seen_keys[key] = true
                        ad_opts[#ad_opts + 1] = { value = a.name, label = a.name .. "  [" .. tostring(a.device_type or "GPU") .. " · " .. tostring(a.backend or "") .. "]" }
                    end
                end
                for idx, opt in ipairs(ad_opts) do
                    local is_sel = (cur_ad == opt.value)
                    if UI.button("ppb_gpu_" .. idx, (is_sel and "[*] " or "[ ] ") .. opt.label, px, py, pw, 23, { active = is_sel, font = UI.fonts.xs, align = "left", allow_truncate = true }) then
                        gp.gpu_adapter = opt.value
                        d.playback.gpu_adapter = opt.value
                    end
                    py = py + 26
                end
                py = py + 4
            end

            py = section_header("Hardware Video Decoding & Compute Pipeline", px, py, pw)
            local hwd, hwdch, hwdhh = UI.switcher("pgpu_hwd", "Hardware Video Decoder (NVDEC / VA-API)", {
                { value = "auto", label = "Auto" },
                { value = "hw",   label = "Forced HW" },
                { value = "cpu",  label = "Software CPU" },
            }, gp.hw_decode or "auto", px, py, pw)
            if hwdch then gp.hw_decode = hwd end
            py = py + hwdhh + 4

            local c1, c1c, c1h = UI.toggle("pgpu_h264", "HW Decode H.264 (AVC)", gp.hw_decode_h264 ~= false, px, py, pw)
            if c1c then gp.hw_decode_h264 = c1 end; py = py + c1h + 2
            local c2, c2c, c2h = UI.toggle("pgpu_hevc", "HW Decode H.265 (HEVC)", gp.hw_decode_hevc ~= false, px, py, pw)
            if c2c then gp.hw_decode_hevc = c2 end; py = py + c2h + 2
            local c3, c3c, c3h = UI.toggle("pgpu_vp9", "HW Decode VP9 (WebM)", gp.hw_decode_vp9 ~= false, px, py, pw)
            if c3c then gp.hw_decode_vp9 = c3 end; py = py + c3h + 2
            local c4, c4c, c4h = UI.toggle("pgpu_av1", "HW Decode AV1", gp.hw_decode_av1 ~= false, px, py, pw)
            if c4c then gp.hw_decode_av1 = c4 end; py = py + c4h + 6

            local vb, vbch, vbhh = UI.slider("pgpu_vram", "Max GPU VRAM Texture Budget", gp.vram_budget_mb or 1536, 256, 8192, px, py, pw, { int = true, default = 1536, suffix = " MB" })
            if vbch then gp.vram_budget_mb = math.floor(vb) end
            py = py + vbhh + 4
            local cp, cpch, cphh = UI.switcher("pgpu_prec", "Compute Pipeline Precision", {
                { value = "8bit", label = "8-bit Fast" },
                { value = "16f",  label = "16-bit Float Linear" },
                { value = "32f",  label = "32-bit Float HDR" },
            }, gp.compute_precision or "8bit", px, py, pw)
            if cpch then gp.compute_precision = cp end
            py = py + cphh + 4
            local fw, fwch, fwhh = UI.switcher("pgpu_fbw", "GPU Fallback Warnings", {
                { value = "toast",  label = "Show Toast" },
                { value = "silent", label = "Silent" },
            }, gp.fallback_warn or "toast", px, py, pw)
            if fwch then gp.fallback_warn = fw end
            py = py + fwhh + 4
            local th, thch, thhh = UI.slider("pgpu_thr", "CPU Worker Thread Limit (0 = Auto)", gp.thread_limit or 0, 0, 32, px, py, pw, { int = true, default = 0 })
            if thch then gp.thread_limit = math.floor(th); d.playback.thread_limit = math.floor(th) end
            py = py + thhh + 4
            local pr, prch, prhh = UI.switcher("pgpu_prio", "Background Render Thread Priority", {
                { value = "normal", label = "Normal" },
                { value = "low",    label = "Low (Keep UI Snappy)" },
            }, gp.render_priority or "normal", px, py, pw)
            if prch then gp.render_priority = pr end
            py = py + prhh + 10
        end
    end

    -- =========================================================================
    -- 5. MEMORY, RAM PREVIEW & DISK CACHE
    -- =========================================================================
    if show_cat("cache") then
        local c = d.cache
        if mq("memory ram cache disk scratch purge clear preroll temporal idle reserve waveform proxy temp") then
            py = section_header("Live Cache Usage & Purge", px, py, pw)
            local stat_line = string.format(
                "RAM Preview: %s / %s (%d frames)  ·  Audio PCM: %s (%d clips)  ·  Disk Cache: %s (%d files)",
                format_bytes(cstats.ram_cache_bytes), format_bytes(cstats.ram_cache_max_bytes or (c.ram_cache_mb or 320) * 1024 * 1024), tonumber(cstats.ram_cache_frames) or 0,
                format_bytes(cstats.audio_cache_bytes), tonumber(cstats.audio_cache_clips) or 0,
                format_bytes(cstats.disk_cache_bytes), tonumber(cstats.disk_cache_files) or 0
            )
            UI.set_color(UI.theme.surface)
            love.graphics.rectangle("fill", px, py, pw, 34)
            UI.solid_rect_outline(px, py, pw, 34, UI.theme.border_dotted)
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.text)
            love.graphics.printf(stat_line, px + 6, py + 4, pw - 12, "left")
            py = py + 40

            local bw3 = math.floor((pw - 12) / 3)
            if UI.button("pc_pram", "Purge RAM Cache", px, py, bw3, 24, { font = UI.fonts.xs, align = "center" }) then
                dispatch("prefs.purge_cache", "ram")
            end
            if UI.button("pc_paud", "Purge Audio Cache", px + bw3 + 6, py, bw3, 24, { font = UI.fonts.xs, align = "center" }) then
                dispatch("prefs.purge_cache", "audio")
            end
            if UI.button("pc_pdisk", "Empty Disk Cache", px + (bw3 + 6) * 2, py, pw - (bw3 + 6) * 2, 24, { danger = true, font = UI.fonts.xs, align = "center" }) then
                dispatch("prefs.purge_cache", "disk")
            end
            py = py + 32

            py = section_header("RAM Preview & Preroll Budgets", px, py, pw)
            local rm, rmch, rmhh = UI.slider("pc_ram", "RAM Preview Cache Cap", c.ram_cache_mb or 320, 64, 4096, px, py, pw, { int = true, default = 320, suffix = " MB" })
            if rmch then c.ram_cache_mb = math.floor(rm) end
            py = py + rmhh + 4
            local osr, osrch, osrhh = UI.slider("pc_osr", "RAM Reserve for OS / Other Apps", c.os_ram_reserve_mb or 1536, 512, 8192, px, py, pw, { int = true, default = 1536, suffix = " MB" })
            if osrch then c.os_ram_reserve_mb = math.floor(osr) end
            py = py + osrhh + 4
            local bg, bgch, bghh = UI.toggle("pc_bg", "Enable Background RAM Pre-Caching", c.bg_cache_enabled ~= false, px, py, pw)
            if bgch then c.bg_cache_enabled = bg end
            py = py + bghh + 4
            local idl, idlch, idlhh = UI.slider("pc_idle", "Edit-Idle Delay Before Background Caching", c.bg_cache_idle_ms or 450, 100, 2000, px, py, pw, { int = true, default = 450, suffix = " ms" })
            if idlch then c.bg_cache_idle_ms = math.floor(idl) end
            py = py + idlhh + 4
            local tpr, tprch, tprhh = UI.slider("pc_tpr", "Temporal FX Seek Preroll Budget", c.temporal_preroll_ms or 350, 50, 2000, px, py, pw, { int = true, default = 350, suffix = " ms" })
            if tprch then c.temporal_preroll_ms = math.floor(tpr) end
            py = py + tprhh + 8

            py = section_header("Disk Cache & Scratch Locations", px, py, pw)
            local dgb, dgbch, dgbhh = UI.slider("pc_dgb", "Max Disk Cache Size", c.disk_cache_max_gb or 8, 1, 200, px, py, pw, { int = true, default = 8, suffix = " GB" })
            if dgbch then c.disk_cache_max_gb = math.floor(dgb) end
            py = py + dgbhh + 6
            py = draw_path_row("pc_ddir", "Primary Disk Cache Folder", c.disk_cache_dir, cstats.disk_cache_dir or "XDG_CACHE_HOME/ditherall", false, px, py, pw, function(np) c.disk_cache_dir = np end, dispatch)
            py = draw_path_row("pc_wdir", "Waveform Peaks Scratch Folder", c.waveform_cache_dir, "Inside Disk Cache", false, px, py, pw, function(np) c.waveform_cache_dir = np end, dispatch)
            py = draw_path_row("pc_pdir", "Proxy Media Scratch Folder", c.proxy_cache_dir, "Inside Disk Cache", false, px, py, pw, function(np) c.proxy_cache_dir = np end, dispatch)
            py = draw_path_row("pc_edir", "Export Temp Scratch Folder", c.export_temp_dir, "Alongside Export Target", false, px, py, pw, function(np) c.export_temp_dir = np end, dispatch)
            py = py + 6
        end
    end

    -- =========================================================================
    -- 6. PLAYBACK & PREVIEW
    -- =========================================================================
    if show_cat("playback") then
        local pb = d.playback
        if mq("playback preview proxy resolution quality hud fps drop frame loop stop focus precomp shuttle jump motion blur samples") then
            py = section_header("Preview Proxy & Performance HUD", px, py, pw)
            local qv, qch, qhh = UI.switcher("ppb_q", "Preview Proxy Resolution", {
                { value = "auto",    label = "Auto" },
                { value = "full",    label = "Full" },
                { value = "half",    label = "Half (1/2)" },
                { value = "quarter", label = "Quarter (1/4)" },
            }, pb.preview_quality or "auto", px, py, pw)
            if qch then pb.preview_quality = qv end
            py = py + qhh + 5

            local dp, dpch, dphh = UI.slider("ppb_dragw", "Interactive Drag Proxy Max Width", pb.drag_proxy_max_w or 960, 480, 1920, px, py, pw, { int = true, default = 960, suffix = " px" })
            if dpch then pb.drag_proxy_max_w = math.floor(dp) end
            py = py + dphh + 5

            local hv, hch, hhh = UI.toggle("ppb_hud", "Show Render Performance HUD", pb.show_perf_hud == true, px, py, pw)
            if hch then pb.show_perf_hud = hv end
            py = py + hhh + 3
            if pb.show_perf_hud then
                local h1, h1c, h1h = UI.toggle("ppb_hfps", "  HUD: Show Real-Time FPS", pb.hud_show_fps ~= false, px, py, pw)
                if h1c then pb.hud_show_fps = h1 end; py = py + h1h + 2
                local h2, h2c, h2h = UI.toggle("ppb_hms", "  HUD: Show Frame Render Time (ms)", pb.hud_show_frame_ms ~= false, px, py, pw)
                if h2c then pb.hud_show_frame_ms = h2 end; py = py + h2h + 2
                local h3, h3c, h3h = UI.toggle("ppb_hbe", "  HUD: Show GPU / CPU Backend", pb.hud_show_backend ~= false, px, py, pw)
                if h3c then pb.hud_show_backend = h3 end; py = py + h3h + 2
                local h4, h4c, h4h = UI.toggle("ppb_hca", "  HUD: Show RAM Cache Fill", pb.hud_show_cache ~= false, px, py, pw)
                if h4c then pb.hud_show_cache = h4 end; py = py + h4h + 4
            end

            py = section_header("Transport, Looping & Motion Blur", px, py + 4, pw)
            local fd, fdch, fdhh = UI.switcher("ppb_drop", "Frame Drop Policy", {
                { value = "realtime_drop", label = "Drop Frames (Real-Time Sync)" },
                { value = "every_frame",   label = "Play Every Frame" },
            }, pb.frame_drop_policy or "realtime_drop", px, py, pw)
            if fdch then pb.frame_drop_policy = fd end
            py = py + fdhh + 5

            local lm, lmch, lmhh = UI.switcher("ppb_loop", "Default Playback Loop Mode", {
                { value = "work_area",   label = "Loop Work Area" },
                { value = "sequence",    label = "Loop Full Sequence" },
                { value = "stop_at_end", label = "Stop at End" },
            }, pb.loop_mode or "work_area", px, py, pw)
            if lmch then pb.loop_mode = lm end
            py = py + lmhh + 5

            local rs, rsch, rshh = UI.toggle("ppb_ret", "Return Playhead to Start Position on Stop", pb.return_to_start_on_stop == true, px, py, pw)
            if rsch then pb.return_to_start_on_stop = rs end
            py = py + rshh + 3
            local pf, pfch, pfhh = UI.toggle("ppb_pfocus", "Pause Playback When Window Loses Focus", pb.pause_on_focus_lost == true, px, py, pw)
            if pfch then pb.pause_on_focus_lost = pf end
            py = py + pfhh + 5

            local pcm, pcmch, pcmhh = UI.switcher("ppb_pcm", "Stepped-In Pre-Comp Playback", {
                { value = "isolated",     label = "Isolated Pre-Comp" },
                { value = "main_context", label = "Main Comp Context" },
            }, pb.precomp_playback_mode or "isolated", px, py, pw)
            if pcmch then pb.precomp_playback_mode = pcm end
            py = py + pcmhh + 5

            local sc, scch, schh = UI.switcher("ppb_shut", "J/K/L Shuttle Speed Curve", {
                { value = "standard", label = "Standard (1x, 2x, 4x, 8x)" },
                { value = "fine",     label = "Fine (1x, 1.5x, 2x, 4x)" },
            }, pb.shuttle_curve or "standard", px, py, pw)
            if scch then pb.shuttle_curve = sc end
            py = py + schh + 5

            local bj, bjch, bjhh = UI.slider("ppb_jump", "Shift+Left / Right Big Jump Step", pb.big_jump_frames or 10, 2, 60, px, py, pw, { int = true, default = 10, suffix = " f" })
            if bjch then pb.big_jump_frames = math.floor(bj) end
            py = py + bjhh + 5

            local mb, mbch, mbhh = UI.switcher("ppb_mb", "Motion Blur Preview", {
                { value = "on",               label = "Always On" },
                { value = "off_during_scrub", label = "Off During Scrub" },
                { value = "off",              label = "Disabled in Preview" },
            }, pb.motion_blur_preview or "on", px, py, pw)
            if mbch then pb.motion_blur_preview = mb end
            py = py + mbhh + 5

            local mbs, mbsch, mbshh = UI.switcher("ppb_mbs", "Default Motion Blur Shutter Samples", {
                { value = 3, label = "3 Samples (Fast)" },
                { value = 5, label = "5 Samples (Balanced)" },
                { value = 9, label = "9 Samples (Smooth)" },
            }, tonumber(pb.motion_blur_samples) or 5, px, py, pw)
            if mbsch then pb.motion_blur_samples = mbs end
            py = py + mbshh + 10
        end
    end

    -- =========================================================================
    -- 7. TIMELINE & EDITING
    -- =========================================================================
    if show_cat("editor") then
        local ed = d.editor
        if mq("timeline editor canvas width height still duration fps sampling snap playhead marker work area grid timecode link audio waveform transition fade track height drop fit paste scroll precomp wheel") then
            py = section_header("Default New Sequence & Canvas", px, py, pw)
            local cw, cwch, cwhh = UI.slider("pe_cw", "Default Canvas Width", ed.default_canvas_w or 1920, 64, 7680, px, py, pw, { int = true, default = 1920, suffix = " px" })
            if cwch then ed.default_canvas_w = math.floor(cw) end
            py = py + cwhh + 4
            local chv, chch, chhh = UI.slider("pe_ch", "Default Canvas Height", ed.default_canvas_h or 1080, 64, 4320, px, py, pw, { int = true, default = 1080, suffix = " px" })
            if chch then ed.default_canvas_h = math.floor(chv) end
            py = py + chhh + 4

            -- Quick canvas resolution chips
            local rx = px
            for _, rc in ipairs({ { "1080p", 1920, 1080 }, { "4K", 3840, 2160 }, { "9:16", 1080, 1920 }, { "1:1", 1080, 1080 }, { "720p", 1280, 720 } }) do
                local rw = UI.fonts.xs:getWidth(rc[1]) + 14
                if UI.button("pe_res_" .. rc[1], rc[1], rx, py, rw, 20, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                    ed.default_canvas_w = rc[2]; ed.default_canvas_h = rc[3]
                end
                rx = rx + rw + 4
            end
            py = py + 26

            local fpsv, fpsch, fpshh = UI.select_list("pe_fps", "Default Sequence Frame Rate", {
                { value = "24000/1001", label = "23.976 fps (Film NTSC)" },
                { value = "24/1",       label = "24 fps (Cinema)" },
                { value = "25/1",       label = "25 fps (PAL)" },
                { value = "30000/1001", label = "29.97 fps (Broadcast)" },
                { value = "30/1",       label = "30 fps (Web Standard)" },
                { value = "50/1",       label = "50 fps (PAL Smooth)" },
                { value = "60000/1001", label = "59.94 fps" },
                { value = "60/1",       label = "60 fps (High Motion)" },
            }, ed.default_fps_rational or "30/1", px, py, pw)
            if fpsch then ed.default_fps_rational = fpsv end
            py = py + fpshh + 5

            local stv, stch, sthh = UI.slider("pe_still", "Default Still Clip Duration", ed.default_still_seconds or 5.0, 0.5, 60.0, px, py, pw, { step = 0.5, default = 5.0, suffix = " s" })
            if stch then ed.default_still_seconds = stv end
            py = py + sthh + 5

            local smp, smpch, smphh = UI.switcher("pe_samp", "Default Image Scaling Filter", {
                { value = "bilinear", label = "Bilinear" },
                { value = "bicubic",  label = "Bicubic" },
                { value = "nearest",  label = "Nearest (Pixel Art)" },
            }, ed.default_sampling or "bilinear", px, py, pw)
            if smpch then ed.default_sampling = smp end
            py = py + smphh + 8

            py = section_header("Snapping, Timecode & Waveforms", px, py, pw)
            local snv, snch, snhh = UI.slider("pe_snap", "Magnetic Snap Tolerance", ed.snap_tolerance_px or 10, 0, 40, px, py, pw, { int = true, default = 10, suffix = " px" })
            if snch then ed.snap_tolerance_px = math.floor(snv) end
            py = py + snhh + 4
            local s1, s1c, s1h = UI.toggle("pe_sph", "Snap to Playhead", ed.snap_playhead ~= false, px, py, pw); if s1c then ed.snap_playhead = s1 end; py = py + s1h + 2
            local s2, s2c, s2h = UI.toggle("pe_sce", "Snap to Clip In / Out Edges", ed.snap_clip_edges ~= false, px, py, pw); if s2c then ed.snap_clip_edges = s2 end; py = py + s2h + 2
            local s3, s3c, s3h = UI.toggle("pe_smk", "Snap to Timeline Markers", ed.snap_markers ~= false, px, py, pw); if s3c then ed.snap_markers = s3 end; py = py + s3h + 2
            local s4, s4c, s4h = UI.toggle("pe_swa", "Snap to Work Area In / Out", ed.snap_work_area ~= false, px, py, pw); if s4c then ed.snap_work_area = s4 end; py = py + s4h + 2
            local s5, s5c, s5h = UI.toggle("pe_sgr", "Snap to Ruler Grid Ticks", ed.snap_grid == true, px, py, pw); if s5c then ed.snap_grid = s5 end; py = py + s5h + 5

            local tcf, tcfch, tcfhh = UI.switcher("pe_tc", "Timecode Display Format", {
                { value = "smpte",      label = "SMPTE" },
                { value = "drop_frame", label = "Drop-Frame" },
                { value = "frames",     label = "Frames" },
                { value = "seconds",    label = "Seconds.ms" },
            }, ed.timecode_format or "smpte", px, py, pw)
            if tcfch then ed.timecode_format = tcf end
            py = py + tcfhh + 5

            local la, lach, lahh = UI.toggle("pe_link", "Auto-Link Video & Audio Tracks on Import", ed.link_audio_on_import ~= false, px, py, pw)
            if lach then ed.link_audio_on_import = la end
            py = py + lahh + 3
            local wf, wfch, wfhh = UI.toggle("pe_wave", "Show Timeline Audio Waveforms", ed.show_waveforms ~= false, px, py, pw)
            if wfch then ed.show_waveforms = wf end
            py = py + wfhh + 4
            local wfs, wfsch, wfshh = UI.switcher("pe_wfs", "Audio Waveform Style", {
                { value = "symmetric", label = "Symmetric Stereo" },
                { value = "rectified", label = "Rectified (Bottom-Up)" },
            }, ed.waveform_style or "symmetric", px, py, pw)
            if wfsch then ed.waveform_style = wfs end
            py = py + wfshh + 8

            py = section_header("Tracks, Pre-Comps & Timeline Navigation", px, py, pw)
            local dtr, dtrch, dtrhh = UI.slider("pe_dtr", "Default Transition Duration", ed.default_transition_frames or 12, 2, 120, px, py, pw, { int = true, default = 12, suffix = " f" })
            if dtrch then ed.default_transition_frames = math.floor(dtr) end
            py = py + dtrhh + 4
            local daf, dafch, dafhh = UI.slider("pe_daf", "Default Audio Crossfade", ed.default_audio_fade_frames or 6, 0, 120, px, py, pw, { int = true, default = 6, suffix = " f" })
            if dafch then ed.default_audio_fade_frames = math.floor(daf) end
            py = py + dafhh + 4
            local thp, thpch, thphh = UI.switcher("pe_thp", "Track Row Height", {
                { value = "compact", label = "Compact" },
                { value = "medium",  label = "Medium" },
                { value = "tall",    label = "Tall" },
            }, ed.track_height_preset or "medium", px, py, pw)
            if thpch then ed.track_height_preset = thp end
            py = py + thphh + 4
            local idf, idfch, idfhh = UI.switcher("pe_idf", "Image Drop Fit-to-Canvas Mode", {
                { value = "fit",     label = "Fit" },
                { value = "fill",    label = "Fill" },
                { value = "native",  label = "1:1 Native" },
                { value = "stretch", label = "Stretch" },
            }, ed.image_drop_fit or "fit", px, py, pw)
            if idfch then ed.image_drop_fit = idf end
            py = py + idfhh + 4
            local asp, aspch, asphh = UI.toggle("pe_asp", "Auto-Select Pasted / Duplicated / Split Clips", ed.auto_select_pasted ~= false, px, py, pw)
            if aspch then ed.auto_select_pasted = asp end
            py = py + asphh + 4
            local asc, ascch, aschh = UI.switcher("pe_asc", "Auto-Scroll Timeline During Playback", {
                { value = "off",    label = "Off" },
                { value = "page",   label = "Page Turn" },
                { value = "smooth", label = "Smooth Center" },
            }, ed.auto_scroll_playhead or "page", px, py, pw)
            if ascch then ed.auto_scroll_playhead = asc end
            py = py + aschh + 4
            local pao, paoch, paohh = UI.toggle("pe_pao", "Auto-Open Pre-Comp Timeline Upon Creation", ed.precomp_auto_open == true, px, py, pw)
            if paoch then ed.precomp_auto_open = pao end
            py = py + paohh + 3
            local ptr, ptrch, ptrhh = UI.toggle("pe_ptr", "Trim New Pre-Comp Duration to Selected Clips", ed.precomp_trim_to_selection ~= false, px, py, pw)
            if ptrch then ed.precomp_trim_to_selection = ptr end
            py = py + ptrhh + 4
            local twm, twmch, twmhh = UI.switcher("pe_twm", "Timeline Mouse Wheel Behavior", {
                { value = "scroll_ctrl_zoom",  label = "Scroll Horiz · Ctrl+Zoom" },
                { value = "zoom_shift_scroll", label = "Zoom · Shift+Scroll" },
            }, ed.timeline_wheel_mode or "scroll_ctrl_zoom", px, py, pw)
            if twmch then ed.timeline_wheel_mode = twm end
            py = py + twmhh + 10
        end
    end

    -- =========================================================================
    -- 8. VIEWER, CANVAS & GUIDES
    -- =========================================================================
    if show_cat("viewer") then
        local vw = d.viewer
        if mq("viewer canvas checkerboard transparency safe title action crosshair thirds aspect guide gizmo anchor motion path rotation snap pixel grid zoom nearest") then
            py = section_header("Transparency Backdrop & Safe Guides", px, py, pw)
            local cs, csch, cshh = UI.switcher("pv_csz", "Checkerboard Size", {
                { value = "small",  label = "Small" },
                { value = "medium", label = "Medium" },
                { value = "large",  label = "Large" },
            }, vw.checker_size or "medium", px, py, pw)
            if csch then vw.checker_size = cs end
            py = py + cshh + 4
            local cst, cstch, csthh = UI.switcher("pv_cst", "Transparency Backdrop Style", {
                { value = "dark",  label = "Dark Checker" },
                { value = "light", label = "Light Checker" },
                { value = "black", label = "Solid Black" },
            }, vw.checker_style or "dark", px, py, pw)
            if cstch then vw.checker_style = cst end
            py = py + csthh + 5

            local g1, g1c, g1h = UI.toggle("pv_tsafe", "Show Title Safe Guide (80%)", vw.show_title_safe == true, px, py, pw); if g1c then vw.show_title_safe = g1 end; py = py + g1h + 2
            local g2, g2c, g2h = UI.toggle("pv_asafe", "Show Action Safe Guide (90%)", vw.show_action_safe == true, px, py, pw); if g2c then vw.show_action_safe = g2 end; py = py + g2h + 2
            local g3, g3c, g3h = UI.toggle("pv_xhair", "Show Center Crosshair", vw.show_crosshair == true, px, py, pw); if g3c then vw.show_crosshair = g3 end; py = py + g3h + 2
            local g4, g4c, g4h = UI.toggle("pv_third", "Show Rule of Thirds Grid", vw.show_thirds == true, px, py, pw); if g4c then vw.show_thirds = g4 end; py = py + g4h + 5

            local ag, agch, aghh = UI.switcher("pv_asp", "Aspect Ratio Crop Guide", {
                { value = "none",   label = "None" },
                { value = "2.39:1", label = "2.39:1" },
                { value = "16:9",   label = "16:9" },
                { value = "9:16",   label = "9:16" },
                { value = "4:5",    label = "4:5" },
                { value = "1:1",    label = "1:1" },
            }, vw.aspect_guide or "none", px, py, pw)
            if agch then vw.aspect_guide = ag end
            py = py + aghh + 8

            py = section_header("Transform Gizmo & Pixel Zoom", px, py, pw)
            local gh, ghch, ghhh = UI.slider("pv_gh", "Gizmo Handle Size", vw.gizmo_handle_px or 8, 5, 16, px, py, pw, { int = true, default = 8, suffix = " px" })
            if ghch then vw.gizmo_handle_px = math.floor(gh) end; py = py + ghhh + 4
            local rs, rsch, rshh = UI.slider("pv_rsnap", "Shift-Rotate Snap Increment", vw.rotation_snap_deg or 15, 1, 90, px, py, pw, { int = true, default = 15, suffix = "°" })
            if rsch then vw.rotation_snap_deg = math.floor(rs) end; py = py + rshh + 4
            local t1, t1c, t1h = UI.toggle("pv_anc", "Show Transform Anchor Point", vw.show_anchor_point ~= false, px, py, pw); if t1c then vw.show_anchor_point = t1 end; py = py + t1h + 2
            local t2, t2c, t2h = UI.toggle("pv_mpth", "Show Keyframed Motion Path Trail", vw.show_motion_path ~= false, px, py, pw); if t2c then vw.show_motion_path = t2 end; py = py + t2h + 2
            local t3, t3c, t3h = UI.toggle("pv_pcrd", "Show Cursor Pixel Coordinates", vw.show_pixel_coords ~= false, px, py, pw); if t3c then vw.show_pixel_coords = t3 end; py = py + t3h + 2
            local t4, t4c, t4h = UI.toggle("pv_zcur", "Zoom Toward Mouse Cursor", vw.zoom_to_cursor ~= false, px, py, pw); if t4c then vw.zoom_to_cursor = t4 end; py = py + t4h + 2
            local t5, t5c, t5h = UI.toggle("pv_n200", "Crisp Nearest-Neighbor Pixel Zoom Above 200%", vw.nearest_above_200_pct ~= false, px, py, pw); if t5c then vw.nearest_above_200_pct = t5 end; py = py + t5h + 4
            local pg, pgch, pghh = UI.slider("pv_pgrid", "1px Pixel Grid Threshold (0 = Off)", vw.pixel_grid_zoom_pct or 800, 0, 1600, px, py, pw, { int = true, default = 800, suffix = "%" })
            if pgch then vw.pixel_grid_zoom_pct = math.floor(pg) end
            py = py + pghh + 10
        end
    end

    -- =========================================================================
    -- 9. ANIMATION, KEYFRAMES & CURVES
    -- =========================================================================
    if show_cat("animation") then
        local an = d.animation
        if mq("animation keyframe easing curve easy ease influence spatial bezier loop auto key diamond audio reactive attack release seed") then
            py = section_header("Keyframes & Curve Editor", px, py, pw)
            local ev, ech, ehh = UI.switcher("pan_ease", "Default Keyframe Interpolation", {
                { value = "Linear",    label = "Linear" },
                { value = "EaseInOut", label = "Easy Ease" },
                { value = "EaseOut",   label = "Ease Out" },
                { value = "Step",      label = "Hold" },
            }, an.default_easing or "EaseInOut", px, py, pw)
            if ech then an.default_easing = ev end
            py = py + ehh + 5
            local ei, eich, eihh = UI.slider("pan_einf", "Easy Ease Handle Influence", an.easy_ease_influence or 33, 10, 90, px, py, pw, { int = true, default = 33, suffix = "%" })
            if eich then an.easy_ease_influence = math.floor(ei) end
            py = py + eihh + 4
            local si, sich, sihh = UI.switcher("pan_spat", "Default Spatial Interpolation", {
                { value = "linear",      label = "Linear" },
                { value = "auto_bezier", label = "Auto Bezier" },
            }, an.default_spatial_interp or "linear", px, py, pw)
            if sich then an.default_spatial_interp = si end
            py = py + sihh + 5
            local ld, ldch, ldhh = UI.slider("pan_dur", "Default Seamless Loop Length", an.default_loop_seconds or 5.0, 0.5, 60.0, px, py, pw, { step = 0.5, default = 5.0, suffix = " s" })
            if ldch then an.default_loop_seconds = ld end
            py = py + ldhh + 4
            local lv, lch, lhh = UI.toggle("pan_loop", "Loop Work Area by Default", an.loop_preview_default ~= false, px, py, pw); if lch then an.loop_preview_default = lv end; py = py + lhh + 3
            local av, ach, ahh = UI.toggle("pan_auto", "Auto-Key Enabled by Default", an.auto_key_default == true, px, py, pw); if ach then an.auto_key_default = av end; py = py + ahh + 3
            local af, afch, afhh = UI.toggle("pan_afr", "Auto-Frame Curve View on Property Select", an.auto_frame_curves ~= false, px, py, pw); if afch then an.auto_frame_curves = af end; py = py + afhh + 4
            local ks, ksch, kshh = UI.slider("pan_ksz", "Keyframe Diamond Size", an.keyframe_size_px or 8, 5, 14, px, py, pw, { int = true, default = 8, suffix = " px" })
            if ksch then an.keyframe_size_px = math.floor(ks) end
            py = py + kshh + 8

            py = section_header("Audio-Reactive Drivers & Determinism", px, py, pw)
            local aa, aach, aahh = UI.slider("pan_atk", "Audio-Reactive Attack Smoothing", an.audio_driver_attack_ms or 25, 1, 500, px, py, pw, { int = true, default = 25, suffix = " ms" })
            if aach then an.audio_driver_attack_ms = math.floor(aa) end
            py = py + aahh + 4
            local ar, arch, arhh = UI.slider("pan_rel", "Audio-Reactive Release Smoothing", an.audio_driver_release_ms or 140, 10, 2000, px, py, pw, { int = true, default = 140, suffix = " ms" })
            if arch then an.audio_driver_release_ms = math.floor(ar) end
            py = py + arhh + 4
            local sp, spch, sphh = UI.switcher("pan_seed", "Procedural Seed Policy", {
                { value = "fixed_project",  label = "Fixed Project Seed (Deterministic)" },
                { value = "randomize_clip", label = "Randomize per New Clip" },
            }, an.seed_policy or "fixed_project", px, py, pw)
            if spch then an.seed_policy = sp end
            py = py + sphh + 10
        end
    end

    -- =========================================================================
    -- 10. EFFECTS, DITHERING & GLITCH DEFAULTS
    -- =========================================================================
    if show_cat("effects") then
        local ef = d.effects
        if mq("effects dither algorithm color space oklab palette alpha glitch timing continuous manual clock intensity inspector stack temporal scrub flash warning") then
            py = section_header("Dithering Defaults", px, py, pw)
            local da, dach, dahh = UI.select_list("pef_algo", "Default Dither Algorithm", {
                { value = "floyd_steinberg", label = "Floyd-Steinberg Error Diffusion" },
                { value = "atkinson",        label = "Atkinson (Mac Classic)" },
                { value = "bayer_4x4",       label = "Ordered Bayer 4x4" },
                { value = "bayer_8x8",       label = "Ordered Bayer 8x8" },
                { value = "blue_noise",      label = "Blue Noise Threshold" },
                { value = "stucki",          label = "Stucki Diffusion" },
            }, ef.default_dither_algo or "floyd_steinberg", px, py, pw)
            if dach then ef.default_dither_algo = da end
            py = py + dahh + 4
            local dc, dcch, dchh = UI.switcher("pef_cs", "Default Dither Color Space", {
                { value = "oklab",  label = "OKLab (Perceptual)" },
                { value = "linear", label = "Linear RGB" },
                { value = "srgb",   label = "sRGB" },
            }, ef.default_dither_colorspace or "oklab", px, py, pw)
            if dcch then ef.default_dither_colorspace = dc end
            py = py + dchh + 4
            local dp, dpch, dphh = UI.select_list("pef_pal", "Default Dither Palette", {
                { value = "bw_1bit",    label = "1-Bit Black & White" },
                { value = "gameboy",    label = "Game Boy 4-Shade" },
                { value = "cga_4",      label = "CGA 4-Color" },
                { value = "pico8",      label = "PICO-8 16-Color" },
                { value = "websafe_16", label = "Auto-Extracted 16-Color" },
            }, ef.default_palette or "bw_1bit", px, py, pw)
            if dpch then ef.default_palette = dp end
            py = py + dphh + 4
            local pa, pach, pahh = UI.toggle("pef_alpha", "Preserve Alpha Channel in Dither FX", ef.dither_preserve_alpha ~= false, px, py, pw)
            if pach then ef.dither_preserve_alpha = pa end
            py = py + pahh + 8

            py = section_header("Glitch FX & Effect Stack Behavior", px, py, pw)
            local gt, gtch, gthh = UI.switcher("pef_gtim", "Default Glitch Timing Mode", {
                { value = "continuous",    label = "Continuous (No Cutoff)" },
                { value = "manual",        label = "Manual Envelope" },
                { value = "preset_events", label = "Preset Burst Events" },
            }, ef.glitch_default_timing or "continuous", px, py, pw)
            if gtch then ef.glitch_default_timing = gt end
            py = py + gthh + 4
            local gc, gcch, gchh = UI.switcher("pef_gclk", "Default Glitch Clock", {
                { value = "sequence",   label = "Sequence Global" },
                { value = "clip_local", label = "Clip Local" },
            }, ef.glitch_default_clock or "sequence", px, py, pw)
            if gcch then ef.glitch_default_clock = gc end
            py = py + gchh + 4
            local gi, gich, gihh = UI.slider("pef_gint", "Default Glitch Intensity Scale", ef.glitch_intensity_scale or 1.0, 0.1, 2.0, px, py, pw, { step = 0.05, default = 1.0, suffix = "x" })
            if gich then ef.glitch_intensity_scale = gi end
            py = py + gihh + 4
            local si, sich, sihh = UI.switcher("pef_pos", "Insert New Effects At", {
                { value = "bottom", label = "Bottom of Stack" },
                { value = "top",    label = "Top of Stack" },
            }, ef.stack_insert_position or "bottom", px, py, pw)
            if sich then ef.stack_insert_position = si end
            py = py + sihh + 4
            local ae, aech, aehh = UI.toggle("pef_aexp", "Auto-Expand Newly Added FX in Inspector", ef.auto_expand_inspector ~= false, px, py, pw); if aech then ef.auto_expand_inspector = ae end; py = py + aehh + 3
            local bt, btch, bthh = UI.toggle("pef_btemp", "Bypass Heavy Temporal FX During Fast Scrub", ef.bypass_temporal_on_scrub == true, px, py, pw); if btch then ef.bypass_temporal_on_scrub = bt end; py = py + bthh + 4
            local fw, fwch, fwhh = UI.slider("pef_flash", "Flash Safety Warning Threshold (WCAG = 3.0 Hz)", ef.flash_warn_threshold_hz or 3.0, 1.0, 10.0, px, py, pw, { step = 0.5, default = 3.0, suffix = " Hz" })
            if fwch then ef.flash_warn_threshold_hz = fw end
            py = py + fwhh + 10
        end
    end

    -- =========================================================================
    -- 11. MEDIA, PROXIES & COLOR MANAGEMENT
    -- =========================================================================
    if show_cat("media") then
        local md = d.media
        if mq("media proxy auto generate resolution codec missing offline watch reload color space srgb rec709 rec2020 lut cube scope brightness skin") then
            py = section_header("Proxy Media & Relinking", px, py, pw)
            local ap, apch, aphh = UI.toggle("pmd_aprox", "Auto-Generate Editing Proxies on High-Res Import", md.auto_proxy_enabled == true, px, py, pw)
            if apch then md.auto_proxy_enabled = ap end; py = py + aphh + 4
            local ath, athch, athhh = UI.switcher("pmd_ath", "Auto-Proxy Trigger Threshold", {
                { value = 720,  label = "> 720p" },
                { value = 1080, label = "> 1080p" },
                { value = 1440, label = "> 1440p" },
                { value = 2160, label = "> 4K" },
            }, tonumber(md.auto_proxy_threshold_h) or 1080, px, py, pw)
            if athch then md.auto_proxy_threshold_h = ath end; py = py + athhh + 4
            local pr, prch, prhh = UI.switcher("pmd_pres", "Proxy Resolution", {
                { value = "540p",  label = "540p (Fastest)" },
                { value = "720p",  label = "720p (Balanced)" },
                { value = "1080p", label = "1080p" },
            }, md.proxy_resolution or "720p", px, py, pw)
            if prch then md.proxy_resolution = pr end; py = py + prhh + 4
            local pc, pcch, pchh = UI.switcher("pmd_pcod", "Proxy Codec", {
                { value = "h264_fast",    label = "H.264 Intra Fast" },
                { value = "prores_proxy", label = "ProRes Proxy" },
                { value = "mjpeg",        label = "MJPEG" },
            }, md.proxy_codec or "h264_fast", px, py, pw)
            if pcch then md.proxy_codec = pc end; py = py + pchh + 5
            local mp, mpch, mphh = UI.switcher("pmd_miss", "Missing / Offline Media Policy", {
                { value = "auto_search",   label = "Auto-Search Project Folder" },
                { value = "prompt",        label = "Prompt Relink Dialog" },
                { value = "offline_slate", label = "Show Offline Slate" },
            }, md.missing_media_policy or "auto_search", px, py, pw)
            if mpch then md.missing_media_policy = mp end; py = py + mphh + 4
            local wf, wfch, wfhh = UI.toggle("pmd_watch", "Watch External Media Files for Changes on Disk", md.watch_external_files ~= false, px, py, pw)
            if wfch then md.watch_external_files = wf end; py = py + wfhh + 8

            py = section_header("Color Management & Video Scopes", px, py, pw)
            local wcs, wcsch, wcshh = UI.switcher("pmd_wcs", "Working Color Space", {
                { value = "srgb",          label = "sRGB" },
                { value = "linear_rec709", label = "Linear Rec.709" },
                { value = "rec2020",       label = "Rec.2020 Wide" },
            }, md.working_color_space or "srgb", px, py, pw)
            if wcsch then md.working_color_space = wcs end; py = py + wcshh + 6
            py = draw_path_row("pmd_lut", "Display Monitor Preview LUT (.cube)", md.monitor_lut_path, "None (Bypass)", true, px, py, pw, function(np) md.monitor_lut_path = np end, dispatch)
            local sb, sbch, sbhh = UI.slider("pmd_sbr", "Waveform / Vectorscope Trace Brightness", md.scope_brightness or 1.0, 0.25, 2.5, px, py, pw, { step = 0.05, default = 1.0, suffix = "x" })
            if sbch then md.scope_brightness = sb end; py = py + sbhh + 4
            local sl, slch, slhh = UI.toggle("pmd_skin", "Show Vectorscope I-Line (Skin Tone Indicator)", md.scope_skin_line ~= false, px, py, pw)
            if slch then md.scope_skin_line = sl end
            py = py + slhh + 10
        end
    end

    -- =========================================================================
    -- 12. SAVING, AUTOSAVE & CRASH RECOVERY
    -- =========================================================================
    if show_cat("recovery") then
        local rc = d.recovery
        if mq("saving autosave crash recovery interval idle checkpoint retention quota folder backup bak relative absolute export") then
            py = section_header("Autosave & Recovery Snapshots", px, py, pw)
            local av, ach, ahh = UI.toggle("pr_en", "Enable Automatic Crash Recovery Snapshots", rc.autosave_enabled ~= false, px, py, pw)
            if ach then rc.autosave_enabled = av end; py = py + ahh + 4
            local iv, ich, ihh = UI.slider("pr_int", "Autosave Interval", rc.interval_seconds or 180, 15, 600, px, py, pw, { int = true, default = 180, suffix = " s" })
            if ich then rc.interval_seconds = math.floor(iv) end; py = py + ihh + 4
            local idv, idch, idhh = UI.slider("pr_idle", "Idle Checkpoint Delay", rc.idle_checkpoint_seconds or 15, 2, 120, px, py, pw, { int = true, default = 15, suffix = " s" })
            if idch then rc.idle_checkpoint_seconds = math.floor(idv) end; py = py + idhh + 4
            local rv, rch, rhh = UI.slider("pr_ret", "Snapshots Kept per Session", rc.retention_count or 20, 1, 100, px, py, pw, { int = true, default = 20 })
            if rch then rc.retention_count = math.floor(rv) end; py = py + rhh + 4
            local qv, qch, qhh = UI.slider("pr_quota", "Max Recovery Disk Quota", rc.max_quota_mb or 1024, 32, 16384, px, py, pw, { int = true, default = 1024, suffix = " MB" })
            if qch then rc.max_quota_mb = math.floor(qv) end; py = py + qhh + 6

            py = draw_path_row("pr_dir", "Custom Recovery Folder", rc.custom_recovery_dir, cstats.recovery_dir or "XDG_STATE_HOME/ditherall/recovery", false, px, py, pw, function(np) rc.custom_recovery_dir = np end, dispatch)

            local rec_info = string.format("Recovery folder: %d file(s) · %s", tonumber(cstats.recovery_files) or 0, format_bytes(cstats.recovery_bytes))
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.text_muted)
            love.graphics.print(UI.truncate(UI.fonts.xs, rec_info, math.max(60, pw - 140)), px, py + 5)
            if UI.button("pr_prune", "Prune Snapshots", px + pw - 134, py, 134, 24, { danger = true, font = UI.fonts.xs, align = "center" }) then
                dispatch("prefs.purge_cache", "recovery")
            end
            py = py + 32

            py = section_header("Project Save Safety", px, py, pw)
            local bk, bkch, bkhh = UI.toggle("pr_bak", "Keep .bak Copy of Previous Save", rc.keep_bak_copy ~= false, px, py, pw); if bkch then rc.keep_bak_copy = bk end; py = py + bkhh + 3
            local abe, abech, abehh = UI.toggle("pr_abe", "Autosave Snapshot Before Launching Exports", rc.autosave_before_export ~= false, px, py, pw); if abech then rc.autosave_before_export = abe end; py = py + abehh + 4
            local pm, pmch, pmhh = UI.switcher("pr_pmode", "Stored Media Path Mode in .dith", {
                { value = "relative", label = "Relative to Project (Portable)" },
                { value = "absolute", label = "Absolute Paths" },
            }, rc.path_mode or "relative", px, py, pw)
            if pmch then rc.path_mode = pm end
            py = py + pmhh + 10
        end
    end

    -- =========================================================================
    -- 13. EXPORT & RENDER QUEUE DEFAULTS
    -- =========================================================================
    if show_cat("export") then
        local ex = d.export
        if mq("export render queue format profile image video encoder nvenc x264 folder overwrite crf quality png compression precomp template concurrent chime notify verify") then
            py = section_header("Default Formats & Encoder", px, py, pw)
            local v, ch, hh = UI.switcher("pex_img", "Default Still Image Format", {
                { value = "png",  label = "PNG (Lossless)" },
                { value = "jpeg", label = "JPEG" },
                { value = "webp", label = "WebP" },
            }, ex.default_image_format or "png", px, py, pw)
            if ch then ex.default_image_format = v end; py = py + hh + 5
            local vv, vch, vhh = UI.switcher("pex_vid", "Default Video Profile", {
                { value = "web_h264",                  label = "Web MP4" },
                { value = "high444_h264",              label = "Sharp 4:4:4" },
                { value = "pixel_perfect_master_ffv1", label = "FFV1 Master" },
                { value = "png_sequence",              label = "PNG Seq" },
                { value = "gif_loop",                  label = "GIF Loop" },
            }, ex.default_video_profile or "web_h264", px, py, pw)
            if vch then ex.default_video_profile = vv end; py = py + vhh + 5
            local hw, hch, hhh = UI.switcher("pex_hw", "Video Hardware / Software Encoder", {
                { value = "auto", label = "Auto (GPU NVENC -> x264)" },
                { value = "cpu",  label = "Software CPU (x264)" },
            }, ex.hardware_encoder or "auto", px, py, pw)
            if hch then ex.hardware_encoder = hw end; py = py + hhh + 6

            local crf, crfch, crfhh = UI.slider("pex_crf", "Default Video Quality (CRF)", ex.default_crf or 18, 8, 34, px, py, pw, { int = true, default = 18 })
            if crfch then ex.default_crf = math.floor(crf) end; py = py + crfhh + 4
            local iq, iqch, iqhh = UI.slider("pex_iq", "Default JPEG / WebP Quality", ex.default_image_quality or 92, 40, 100, px, py, pw, { int = true, default = 92, suffix = "%" })
            if iqch then ex.default_image_quality = math.floor(iq) end; py = py + iqhh + 4
            local pc, pcch, pchh = UI.slider("pex_pngc", "PNG Compression Level (0 = Fast, 9 = Smallest)", ex.png_compression or 6, 0, 9, px, py, pw, { int = true, default = 6 })
            if pcch then ex.png_compression = math.floor(pc) end; py = py + pchh + 6

            py = section_header("Output Paths, Queue & Post-Render Actions", px, py, pw)
            py = draw_path_row("pex_odir", "Default Export Output Folder", ex.default_output_dir, "Remember Last Export Folder", false, px, py, pw, function(np) ex.default_output_dir = np end, dispatch)
            local ow, owch, owhh = UI.switcher("pex_ow", "Filename Overwrite Policy", {
                { value = "ask",       label = "Ask" },
                { value = "unique",    label = "Auto-Increment (_2, _3)" },
                { value = "overwrite", label = "Overwrite" },
            }, ex.overwrite_policy or "ask", px, py, pw)
            if owch then ex.overwrite_policy = ow end; py = py + owhh + 4
            local mc, mcch, mchh = UI.slider("pex_conc", "Max Concurrent Render Jobs (1 Recommended <=8 GB RAM)", ex.max_concurrent_jobs or 1, 1, 4, px, py, pw, { int = true, default = 1 })
            if mcch then ex.max_concurrent_jobs = math.floor(mc) end; py = py + mchh + 4
            local vl, vlch, vlhh = UI.switcher("pex_ver", "Post-Export Verification Level", {
                { value = "strict", label = "Strict ffprobe" },
                { value = "quick",  label = "Quick Size Check" },
                { value = "skip",   label = "Skip" },
            }, ex.verification_level or "strict", px, py, pw)
            if vlch then ex.verification_level = vl end; py = py + vlhh + 5
            local t1, t1c, t1h = UI.toggle("pex_chime", "Play Audio Completion Chime When Queue Finishes", ex.play_finish_chime ~= false, px, py, pw); if t1c then ex.play_finish_chime = t1 end; py = py + t1h + 3
            local t2, t2c, t2h = UI.toggle("pex_notif", "Show Toast Notification on Job Completion", ex.desktop_notify ~= false, px, py, pw); if t2c then ex.desktop_notify = t2 end; py = py + t2h + 3
            local t3, t3c, t3h = UI.toggle("pex_openf", "Auto-Open Output Folder After Render", ex.auto_open_folder == true, px, py, pw); if t3c then ex.auto_open_folder = t3 end; py = py + t3h + 3
            local t4, t4c, t4h = UI.toggle("pex_keep", "Keep Completed Jobs in Queue List", ex.keep_completed_jobs ~= false, px, py, pw); if t4c then ex.keep_completed_jobs = t4 end
            py = py + t4h + 10
        end
    end

    -- =========================================================================
    -- 14. KEYBOARD SHORTCUTS & INPUT DEVICES
    -- =========================================================================
    if show_cat("shortcuts") then
        local sk = d.shortcuts
        if mq("shortcuts keyboard keymap rebind profile kdenlive after effects premiere resolve mouse scroll invert slider sensitivity pan double click") then
            py = section_header("Keyboard Shortcut Profile & Interactive Rebinding", px, py, pw)
            local v, ch, hh = UI.switcher("psk_prof", "Base Shortcut Profile", {
                { value = "default",       label = "Default" },
                { value = "kdenlive",      label = "Kdenlive" },
                { value = "after_effects", label = "After Effects" },
                { value = "premiere",      label = "Premiere" },
                { value = "resolve",       label = "Resolve" },
            }, sk.profile or "default", px, py, pw)
            if ch then sk.profile = v end
            py = py + hh + 6

            if PrefsDialog._rebind_conflict then
                love.graphics.setFont(UI.fonts.xs)
                UI.set_color(UI.theme.warn or UI.theme.danger)
                love.graphics.print(UI.truncate(UI.fonts.xs, PrefsDialog._rebind_conflict, pw), px, py)
                py = py + 17
            end

            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.text_muted)
            local tip_rb = PrefsDialog._rebinding_action
                and ("LISTENING: Press any key combo for '" .. tostring(PrefsDialog._rebinding_action) .. "' (Esc to cancel)…")
                or "Click any shortcut button below to rebind it live."
            love.graphics.print(UI.truncate(UI.fonts.xs, tip_rb, math.max(60, pw - 134)), px, py + 4)
            if UI.button("psk_clr_all", "Clear Custom Keys", px + pw - 128, py, 128, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                sk.custom_bindings = {}
                PrefsDialog._rebinding_action = nil
                PrefsDialog._rebind_conflict = nil
            end
            py = py + 28

            for _, act in ipairs(SHORTCUT_ACTIONS) do
                if mq("shortcuts keyboard " .. act.label .. " " .. act.id .. " " .. act.def) then
                    local cur_key, is_custom = get_action_binding(sk, act)
                    local is_listening = (PrefsDialog._rebinding_action == act.id)
                    local rst_w = is_custom and 22 or 0
                    local key_bw = 128
                    local lbl_w = math.max(60, pw - key_bw - rst_w - 10)
                    love.graphics.setFont(UI.fonts.xs)
                    UI.set_color(is_custom and (UI.theme.accent or UI.theme.text) or UI.theme.text_dim)
                    love.graphics.print(UI.truncate(UI.fonts.xs, act.label, lbl_w), px, py + 4)
                    local klbl = is_listening and "[Press key…]" or cur_key:upper()
                    if UI.button("psk_rb_" .. act.id, klbl, px + lbl_w + 4, py, key_bw, 21, {
                        active = is_listening, primary = is_listening, ghost = (not is_listening and not is_custom),
                        font = UI.fonts.xs, align = "center", tooltip = "Click then press new shortcut for " .. act.label,
                    }) then
                        PrefsDialog._rebinding_action = is_listening and nil or act.id
                        PrefsDialog._rebind_conflict = nil
                    end
                    if is_custom then
                        if UI.button("psk_rr_" .. act.id, "×", px + lbl_w + key_bw + 8, py, 20, 21, { ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Reset to profile default" }) then
                            sk.custom_bindings[act.id] = nil
                        end
                    end
                    py = py + 24
                end
            end
            py = py + 8

            py = section_header("Mouse, Trackpad & Drag Controls", px, py, pw)
            local iv, ivch, ivhh = UI.toggle("psk_invv", "Invert Vertical Scroll Direction", sk.invert_scroll_v == true, px, py, pw); if ivch then sk.invert_scroll_v = iv end; py = py + ivhh + 3
            local ih, ihch, ihhh = UI.toggle("psk_invh", "Invert Horizontal Scroll Direction", sk.invert_scroll_h == true, px, py, pw); if ihch then sk.invert_scroll_h = ih end; py = py + ihhh + 4
            local ss, ssch, sshh = UI.slider("psk_sens", "Slider Drag Sensitivity", sk.slider_sensitivity or 1.0, 0.25, 3.0, px, py, pw, { step = 0.05, default = 1.0, suffix = "x" })
            if ssch then sk.slider_sensitivity = ss end; py = py + sshh + 4
            local fm, fmch, fmhh = UI.slider("psk_fine", "Shift Fine-Drag Multiplier", sk.fine_drag_multiplier or 0.15, 0.05, 0.50, px, py, pw, { step = 0.05, default = 0.15, suffix = "x" })
            if fmch then sk.fine_drag_multiplier = fm end; py = py + fmhh + 5
            local pb, pbch, pbhh = UI.switcher("psk_pan", "Viewer Pan Button", {
                { value = "middle_or_space", label = "Middle Mouse or Space" },
                { value = "middle_only",     label = "Middle Mouse Only" },
                { value = "space_only",      label = "Space + Drag Only" },
            }, sk.pan_button or "middle_or_space", px, py, pw)
            if pbch then sk.pan_button = pb end; py = py + pbhh + 5
            local dc, dcch, dchh = UI.switcher("psk_dbl", "Double-Click Timeline Clip Action", {
                { value = "open_precomp_or_props", label = "Open Pre-Comp / Inspector" },
                { value = "open_source_monitor",   label = "Load in Source Monitor" },
                { value = "reveal_in_bin",         label = "Reveal in Media Bin" },
            }, sk.double_click_clip_action or "open_precomp_or_props", px, py, pw)
            if dcch then sk.double_click_clip_action = dc end
            py = py + dchh + 10
        end
    end

    -- =========================================================================
    -- 15. EXTERNAL TOOLS, PATHS & DIAGNOSTICS
    -- =========================================================================
    if show_cat("tools") then
        local tl = d.tools
        if mq("tools external ffmpeg ffprobe encoder nvenc lut preset font matrix log diagnostics report config") then
            py = section_header("FFmpeg & Media Tooling", px, py, pw)
            local ff_ver = tostring(cstats.ffmpeg_version or "Click Rescan or reopen to probe ffmpeg")
            local ff_enc = (type(cstats.ffmpeg_encoders) == "table" and #cstats.ffmpeg_encoders > 0)
                and table.concat(cstats.ffmpeg_encoders, ", ") or "(not probed)"
            UI.set_color(UI.theme.surface)
            love.graphics.rectangle("fill", px, py, pw, 42)
            UI.solid_rect_outline(px, py, pw, 42, UI.theme.border_dotted)
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.text)
            love.graphics.print(UI.truncate(UI.fonts.xs, ff_ver, pw - 12), px + 6, py + 5)
            UI.set_color(UI.theme.accent or UI.theme.text_dim)
            love.graphics.print(UI.truncate(UI.fonts.xs, "Encoders: " .. ff_enc, pw - 12), px + 6, py + 23)
            py = py + 48

            py = draw_path_row("ptl_ff", "Custom ffmpeg Binary Path", tl.ffmpeg_path, "System PATH (ffmpeg)", true, px, py, pw, function(np) tl.ffmpeg_path = np end, dispatch)
            py = draw_path_row("ptl_fp", "Custom ffprobe Binary Path", tl.ffprobe_path, "System PATH (ffprobe)", true, px, py, pw, function(np) tl.ffprobe_path = np end, dispatch)

            py = section_header("User Asset & Library Folders", px, py + 4, pw)
            py = draw_path_row("ptl_lut", "Custom LUTs Folder (.cube)", tl.luts_dir, "XDG_CONFIG_HOME/ditherall/luts", false, px, py, pw, function(np) tl.luts_dir = np end, dispatch)
            py = draw_path_row("ptl_pre", "Custom Presets Folder", tl.presets_dir, "XDG_CONFIG_HOME/ditherall/presets", false, px, py, pw, function(np) tl.presets_dir = np end, dispatch)
            py = draw_path_row("ptl_fnt", "Custom Fonts Folder (.ttf / .otf)", tl.fonts_dir, "System + Built-in Fonts", false, px, py, pw, function(np) tl.fonts_dir = np end, dispatch)
            py = draw_path_row("ptl_mat", "Custom Dither Threshold Matrices Folder", tl.matrices_dir, "XDG_CONFIG_HOME/ditherall/matrices", false, px, py, pw, function(np) tl.matrices_dir = np end, dispatch)

            py = section_header("Logging & System Hardware Report", px, py + 4, pw)
            local lv, lch, lhh = UI.switcher("ptl_log", "Diagnostic Log Verbosity", {
                { value = "error", label = "Error" },
                { value = "warn",  label = "Warn" },
                { value = "info",  label = "Info" },
                { value = "debug", label = "Debug" },
            }, tl.log_level or "warn", px, py, pw)
            if lch then tl.log_level = lv end; py = py + lhh + 6

            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.text_muted)
            love.graphics.print(UI.truncate(UI.fonts.xs, "Config Dir: " .. tostring(cstats.config_dir or "~/.config/ditherall"), pw), px, py)
            py = py + 18

            local now_t = love.timer and love.timer.getTime() or 0
            local rep_lbl = (now_t < (PrefsDialog._report_copied_until or 0)) and "Hardware Report Copied!" or "Copy System & Hardware Report to Clipboard"
            if UI.button("ptl_rep", rep_lbl, px, py, pw, 26, { primary = true, font = UI.fonts.xs, align = "center" }) then
                local report = table.concat({
                    "Ditherall System Report",
                    "GPU Active: " .. tostring(ginfo.active_backend or "?") .. " — " .. tostring(ginfo.active_adapter or "?") .. " (" .. tostring(ginfo.active_api or "?") .. ")",
                    "Audio Active: " .. tostring(ainfo.active_driver or "?") .. " — " .. tostring(ainfo.active_device or "?") .. " (" .. tostring(ainfo.sample_rate or 0) .. " Hz / " .. tostring(ainfo.buffer_size or 0) .. " smp)",
                    "Audio Outputs: " .. table.concat(ainfo.output_devices or {}, ", "),
                    "FFmpeg: " .. ff_ver,
                    "Encoders: " .. ff_enc,
                    "RAM Cache: " .. format_bytes(cstats.ram_cache_bytes) .. " / " .. format_bytes(cstats.ram_cache_max_bytes),
                    "Config Dir: " .. tostring(cstats.config_dir or ""),
                }, "\n")
                if love.system and love.system.setClipboardText then
                    pcall(love.system.setClipboardText, report)
                end
                PrefsDialog._report_copied_until = now_t + 2.0
                dispatch("ui.notify_ok", "Copied system & hardware report to clipboard")
            end
            py = py + 34
        end
    end

    local content_h = (py + (PrefsDialog.scroll or 0)) - py0 + 18
    UI.pop_clip()

    PrefsDialog._max_scroll = math.max(0, content_h - body_h)
    local ns_body = UI.draw_scrollbar("prefs_body_sb", body_x, body_y, body_w, body_h, PrefsDialog.scroll, content_h)
    PrefsDialog.scroll = math.max(0, math.min(PrefsDialog._max_scroll, ns_body))

    -- Footer Bar: Restore Category Defaults | Cancel | Apply & Save
    local fy = my + mh - 46
    UI.dotted_hline(mx, fy, mw)
    local f_xs = UI.fonts.xs
    local app_w = math.max(f_xs:getWidth("Apply & Save") + 20, 112)
    local can_w = math.max(f_xs:getWidth("Cancel") + 20, 84)
    local max_rst_w = math.max(96, mw - app_w - can_w - 44)
    local rst_lbl = (f_xs:getWidth("Restore Category Defaults") + 20 <= max_rst_w) and "Restore Category Defaults" or "Reset Category"
    local rst_w = math.min(max_rst_w, f_xs:getWidth(rst_lbl) + 20)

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
        PrefsDialog._rebinding_action = nil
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
        PrefsDialog.scroll = math.max(0, math.min(PrefsDialog._max_scroll or 0, (PrefsDialog.scroll or 0) - wy * 36))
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
    -- Interactive shortcut key capture!
    if PrefsDialog._rebinding_action and PrefsDialog.draft then
        if key == "escape" then
            PrefsDialog._rebinding_action = nil
            PrefsDialog._rebind_conflict = nil
            return true
        end
        if key == "lctrl" or key == "rctrl" or key == "lshift" or key == "rshift" or key == "lalt" or key == "ralt" or key == "lgui" or key == "rgui" then
            return true
        end
        local parts = {}
        if love.keyboard.isDown("lctrl") or love.keyboard.isDown("rctrl") then parts[#parts + 1] = "ctrl" end
        if love.keyboard.isDown("lshift") or love.keyboard.isDown("rshift") then parts[#parts + 1] = "shift" end
        if love.keyboard.isDown("lalt") or love.keyboard.isDown("ralt") then parts[#parts + 1] = "alt" end
        parts[#parts + 1] = tostring(key):lower()
        local combo = table.concat(parts, "+")

        local sk = ensure_sections(PrefsDialog.draft).shortcuts
        -- Check conflict against other actions
        local conflict_lbl = nil
        for _, act in ipairs(SHORTCUT_ACTIONS) do
            if act.id ~= PrefsDialog._rebinding_action then
                local existing = get_action_binding(sk, act)
                if existing == combo then
                    conflict_lbl = act.label
                    break
                end
            end
        end
        sk.custom_bindings[PrefsDialog._rebinding_action] = combo
        if conflict_lbl then
            PrefsDialog._rebind_conflict = string.format("Note: '%s' was also bound to '%s' — updated '%s' to '%s'.", combo:upper(), conflict_lbl, PrefsDialog._rebinding_action, combo:upper())
        else
            PrefsDialog._rebind_conflict = nil
        end
        PrefsDialog._rebinding_action = nil
        return true
    end

    if UI.focused_input_id == "prefs_search" then
        local ns, handled, submitted, cancelled = UI.text_edit_key("prefs_search", PrefsDialog.search, key)
        if ns ~= PrefsDialog.search then
            PrefsDialog.search = ns
            PrefsDialog.scroll = 0
        end
        if submitted or cancelled then
            UI.focused_input_id = nil
            return true
        end
        if handled then return true end
    end
    if key == "escape" then
        PrefsDialog.close(orig_prefs)
        return true
    end
    return true
end

PrefsDialog.SHORTCUT_ACTIONS = SHORTCUT_ACTIONS
PrefsDialog.PROFILE_DEFAULTS = PROFILE_DEFAULTS
PrefsDialog.get_action_binding = get_action_binding

return PrefsDialog
