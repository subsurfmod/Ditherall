-- Central Action Registry, Measured Priority Topbar, Shortcut Profiles & Command Palette (Ctrl+K)
-- Studio Redesign Part I §5 & §10 (ST-08, ST-10, UI-01, UX-25, UX-40, UX-41, UX-44)
local UI = require("lib.ui")

local Actions = {}

Actions.palette_open = false
Actions.palette_query = ""
Actions.palette_sel = 1
Actions.palette_scroll = 0
Actions._palette_max_scroll = 0
Actions.open_menu = nil    -- nil | "__overflow__" | "file" | "edit" | "view" | "layer" | "sequence" | "effects" | "animation" | "help"
Actions.overflow_sub = "file"

Actions.MENUS = {
    {
        id = "file", label = "File", items = {
            { id = "project.home",       label = "Welcome / Home…",       shortcut = "" },
            { id = "project.new",        label = "New Project…",          shortcut = "Ctrl+N" },
            { id = "project.open",       label = "Open Project (.dith)…", shortcut = "Ctrl+O" },
            { id = "media.open_image",   label = "Open Image…",           shortcut = "Ctrl+Shift+O" },
            { id = "media.import_video", label = "Import Video / Media…", shortcut = "Ctrl+I" },
            { sep = true },
            { id = "project.save",       label = "Save Project",          shortcut = "Ctrl+S" },
            { id = "project.save_as",    label = "Save Project As…",      shortcut = "Ctrl+Shift+S" },
            { id = "project.close",      label = "Close Project",         shortcut = "Ctrl+W" },
            { id = "project.collect",    label = "Collect Project Files…",shortcut = "" },
            { id = "media.relink",       label = "Relink Missing Media…", shortcut = "" },
            { sep = true },
            { id = "delivery.open",      label = "Export / Render…",      shortcut = "Ctrl+E" },
            { id = "prefs.open",         label = "Preferences…",          shortcut = "Ctrl+," },
        },
    },
    {
        id = "edit", label = "Edit", items = {
            { id = "edit.undo",          label = "Undo",                  shortcut = "Ctrl+Z" },
            { id = "edit.redo",          label = "Redo",                  shortcut = "Ctrl+Shift+Z" },
            { sep = true },
            { id = "stage.open_dialog",  label = "Stage / Canvas Size…",  shortcut = "" },
            { id = "palette.open",       label = "Command Palette…",      shortcut = "Ctrl+K" },
            { id = "prefs.open",         label = "Preferences…",          shortcut = "Ctrl+," },
        },
    },
    {
        id = "view", label = "View", items = {
            { id = "workspace.home",       label = "Home / Welcome",        shortcut = "" },
            { id = "workspace.image",      label = "Image Workspace",       shortcut = "Alt+1" },
            { id = "workspace.video",      label = "Video Workspace",       shortcut = "Alt+2" },
            { id = "workspace.video_anim", label = "Video Animation Panel", shortcut = "Alt+3" },
            { id = "workspace.preset_lab", label = "Preset Lab",            shortcut = "Alt+4" },
            { sep = true },
            { id = "view.fit",             label = "Fit Canvas to View",    shortcut = "0" },
            { id = "view.zoom_100",        label = "Actual Pixels (1:1)",   shortcut = "1" },
            { id = "view.compare",         label = "Toggle Before / After", shortcut = "\\" },
            { id = "view.scopes",          label = "Toggle Video Scopes",   shortcut = "" },
        },
    },
    {
        id = "layer", label = "Layer", items = {
            { id = "layer.add_image",      label = "Add Image Layer…",      shortcut = "" },
            { id = "layer.add_text",       label = "Add Text Layer",        shortcut = "" },
            { id = "layer.add_shape",      label = "Add Shape Layer",       shortcut = "" },
            { id = "layer.add_solid",      label = "Add Solid Layer",       shortcut = "" },
            { id = "layer.add_gradient",   label = "Add Gradient Layer",    shortcut = "" },
            { id = "layer.add_generator",  label = "Add Generator Layer",   shortcut = "" },
            { id = "layer.add_adjustment", label = "Add Adjustment Layer",  shortcut = "" },
            { id = "layer.add_group",      label = "Add Group Layer",       shortcut = "" },
            { id = "layer.add_null",       label = "Add Null Control",      shortcut = "" },
            { sep = true },
            { id = "layer.precompose",     label = "Precompose Selected",   shortcut = "Ctrl+Shift+C" },
        },
    },
    {
        id = "sequence", label = "Sequence", items = {
            { id = "comp.add_editable",    label = "Send Editable Artwork to Video", shortcut = "" },
            { id = "comp.add_original",    label = "Send Original Image to Video",   shortcut = "" },
            { id = "comp.add_snapshot",    label = "Send Rendered Snapshot to Video",shortcut = "" },
            { sep = true },
            { id = "stage.open_dialog",       label = "Stage / Canvas Size…",      shortcut = "" },
            { id = "nle.add_adjustment_clip", label = "Add Adjustment Layer Clip", shortcut = "" },
            { id = "nle.add_text_clip",       label = "Add Text / Title Clip",     shortcut = "" },
            { id = "nle.add_solid_clip",      label = "Add Solid Matte Clip",      shortcut = "" },
            { id = "nle.add_generator_clip",  label = "Add Generator Clip",        shortcut = "" },
            { id = "nle.add_shape_clip",      label = "Add Shape Clip",            shortcut = "" },
            { id = "nle.add_gradient_clip",   label = "Add Gradient Clip",         shortcut = "" },
            { id = "nle.add_track",           label = "Add Video Track",           shortcut = "" },
            { id = "nle.split",            label = "Split Clip at Playhead",shortcut = "S" },
            { id = "nle.unlink",           label = "Unlink Selected A/V",   shortcut = "" },
        },
    },
    {
        id = "effects", label = "Effects", items = {
            { id = "fx.add_dither",            label = "Add Dither Engine Pass",               shortcut = "" },
            { id = "fx.add_modulation_studio", label = "Add Modulation Studio (Emissive Lattice)", shortcut = "" },
            { id = "fx.add_advanced_glitch",   label = "Advanced Glitch & Signal Corruption",  shortcut = "" },
            { id = "fx.add_spectral",        label = "Add Spectral Phosphor Pass",           shortcut = "" },
            { id = "fx.add_rutt_etra",     label = "Add Rutt/Etra Scanlines",    shortcut = "" },
            { id = "fx.add_crt",           label = "Add CRT Scanlines",          shortcut = "" },
            { id = "fx.add_vhs_overlay",   label = "Add VHS Camcorder Overlay",  shortcut = "" },
            { id = "fx.add_screen_shake",  label = "Add Screen Shake & Skew",    shortcut = "" },
            { id = "fx.add_bloom",         label = "Add Halation / Bloom",       shortcut = "" },
            { id = "fx.add_grain",         label = "Add Film Grain",             shortcut = "" },
            { id = "fx.add_grade",         label = "Add Color Grade",            shortcut = "" },
            { sep = true },
            { id = "labs.open",            label = "Studio Labs (Graph / Matrix / Brush / Live)…", shortcut = "Ctrl+Shift+L" },
        },
    },
    {
        -- UX-25: Generic animation commands (no hardcoded effect presets)
        id = "animation", label = "Animation", items = {
            { id = "anim.toggle_keyframe",  label = "Toggle Keyframe",         shortcut = "K" },
            { id = "anim.open_driver",      label = "Open Property Driver…",   shortcut = "" },
            { id = "anim.reveal_curves",    label = "Reveal Curves",           shortcut = "" },
            { id = "anim.toggle_only_anim", label = "Toggle Animated Only",    shortcut = "U" },
            { id = "anim.bake_channel",     label = "Bake Channel",            shortcut = "" },
            { sep = true },
            { id = "motion.validate_loop",  label = "Validate Seamless Loop",  shortcut = "" },
            { id = "comp.animate_artwork",  label = "Animate Artwork in Video…", shortcut = "" },
        },
    },
    {
        id = "help", label = "Help", items = {
            { id = "help.user_manual",     label = "User Manual (HTML)…",        shortcut = "F1" },
            { sep = true },
            { id = "help.load_sample",     label = "Load Studio Sample Pattern", shortcut = "" },
            { id = "palette.open",         label = "Command Palette…",           shortcut = "Ctrl+K" },
            { id = "prefs.open",           label = "Keyboard Shortcuts…",        shortcut = "Ctrl+," },
        },
    },
}

-- Flatten all commands for Command Palette fuzzy filtering
function Actions.all_commands()
    local seen, out = {}, {}
    for _, menu in ipairs(Actions.MENUS) do
        for _, item in ipairs(menu.items) do
            if not item.sep and not seen[item.id] then
                seen[item.id] = true
                out[#out + 1] = {
                    id = item.id,
                    label = item.label,
                    category = menu.label,
                    shortcut = item.shortcut or "",
                }
            end
        end
    end
    return out
end

function Actions.filtered_commands(q)
    local all = Actions.all_commands()
    q = (q or ""):lower():gsub("^%s+", ""):gsub("%s+$", "")
    if q == "" then return all end
    local res = {}
    for _, c in ipairs(all) do
        local hay = (c.category .. " " .. c.label .. " " .. c.id):lower()
        if hay:find(q, 1, true) then
            res[#res + 1] = c
        end
    end
    return res
end

function Actions.open_command_palette()
    Actions.palette_open = true
    Actions.palette_query = ""
    Actions.palette_sel = 1
    Actions.palette_scroll = 0
    Actions.open_menu = nil
    UI.focused_input_id = "cmd_palette_search"
end

function Actions.close_command_palette()
    Actions.palette_open = false
    if UI.focused_input_id == "cmd_palette_search" then
        UI.focused_input_id = nil
    end
end

-- UX-40: Measured Priority Topbar
-- Measures brand + menus + workspace tabs + right controls (Export / Ctrl+K / Offline / dirty `*`).
-- When narrow (1040x660 or 150%/200% scale), collapses menus into a crisp `[Menu ▾]` overflow button
-- so workspace tabs, Export CTA, and explicit unsaved `*` dirty badge NEVER collide or vanish!
function Actions.draw_topbar(W, state, dispatch)
    local H = 36
    local f_xs = UI.fonts.xs
    local f_sm = UI.fonts.sm
    UI.set_color(UI.theme.surface)
    love.graphics.rectangle("fill", 0, 0, W, H)
    UI.dotted_hline(0, H - 1, W)

    local st = (state and state.status) or {}
    local is_dirty = (st.dirty == true)
    local missing_n = tonumber(st.missing_media_count) or 0
    local ultra = (W < 620)
    local compact = (W < 1040)

    -- 1. Measure RIGHT priority zone (always guaranteed non-overlapping!)
    local exp_lbl = ultra and "Exp" or (compact and "Export" or "Export…")
    local exp_w = math.max(ultra and 44 or 64, f_xs:getWidth(exp_lbl) + (ultra and 12 or 20))
    local cmd_lbl = (compact or ultra) and "^K" or "Ctrl+K"
    local cmd_w = math.max(ultra and 28 or 40, f_xs:getWidth(cmd_lbl) + 12)
    local off_lbl = (missing_n > 0) and ("!" .. tostring(missing_n) .. ((compact or ultra) and "" or " Offline")) or nil
    local off_w = off_lbl and (f_xs:getWidth(off_lbl) + 12) or 0
    local dirty_pill_w = is_dirty and (f_xs:getWidth("*") + 12) or 0

    -- Top-bar Update CTA: ONLY visible when an update is available or actively downloading/installing/ready!
    -- Otherwise completely hidden here and tucked away inside Preferences -> General -> Software Updates.
    local upd = state and state.updater
    local upd_phase = upd and upd.phase or "idle"
    local show_upd_btn = upd and (not upd.dismissed) and (
        upd.update_available == true
        or upd_phase == "downloading"
        or upd_phase == "verifying"
        or upd_phase == "installing"
        or upd_phase == "installed_restart_required"
    )
    local upd_lbl = nil
    local upd_w = 0
    if show_upd_btn then
        local ver_tag = (upd.latest_version and upd.latest_version ~= "") and ("v" .. tostring(upd.latest_version)) or ""
        if upd_phase == "downloading" then
            local pct = math.floor((tonumber(upd.progress) or 0) * 100 + 0.5)
            upd_lbl = ultra and (pct .. "%") or ("Updating " .. pct .. "%")
        elseif upd_phase == "verifying" then
            upd_lbl = ultra and "Ver…" or "Verifying…"
        elseif upd_phase == "installing" then
            upd_lbl = ultra and "Inst…" or "Installing…"
        elseif upd_phase == "installed_restart_required" then
            upd_lbl = ultra and "Restart" or ("Restart " .. ver_tag)
        else
            upd_lbl = ultra and "Upd" or (compact and ("Upd " .. ver_tag) or ("Update " .. ver_tag))
        end
        upd_w = math.max(ultra and 36 or 72, f_xs:getWidth(upd_lbl) + 14)
    end

    local right_core_w = 6 + exp_w + 4 + cmd_w
        + (off_w > 0 and (4 + off_w) or 0)
        + (upd_w > 0 and (4 + upd_w) or 0)
        + 6

    -- 2. Measure WORKSPACE TABS (priority zone — never vanishes!)
    local tabs = ultra and {
        { id = "home",       label = "HM" },
        { id = "image",      label = "IMG" },
        { id = "video",      label = "VID" },
        { id = "preset_lab", label = "PRE" },
    } or {
        { id = "home",       label = "HOME" },
        { id = "image",      label = "IMAGE" },
        { id = "video",      label = "VIDEO" },
        { id = "preset_lab", label = "PRESETS" },
    }
    local tpad = ultra and 8 or (compact and 10 or 16)
    local tab_widths = {}
    local tabs_total_w = 0
    for i, t in ipairs(tabs) do
        local tw = f_xs:getWidth(t.label) + tpad
        tab_widths[i] = tw
        tabs_total_w = tabs_total_w + tw + 2
    end
    tabs_total_w = tabs_total_w - 2

    -- 3. Measure LEFT BRAND
    local brand_font = compact and f_xs or f_sm
    local brand_lbl = ultra and "D" or (compact and "DITH" or "DITHERALL")
    local brand_x = ultra and 5 or 8
    local brand_w = brand_font:getWidth(brand_lbl)
    local sep_x = brand_x + brand_w + (ultra and 5 or (compact and 7 or 10))
    local menu_start_x = sep_x + (ultra and 4 or 6)

    -- 4. Measure FULL INLINE MENUS vs `[Menu ▾]` OVERFLOW
    local mpad = compact and 4 or 6
    local full_menus_w = 0
    local menu_widths = {}
    for i, m in ipairs(Actions.MENUS) do
        local mw = f_xs:getWidth(m.label) + mpad * 2
        menu_widths[i] = mw
        full_menus_w = full_menus_w + mw + 2
    end
    local overflow_lbl = "Menu ▾"
    local overflow_w = f_xs:getWidth(overflow_lbl) + 14

    local needed_for_inline = menu_start_x + full_menus_w + 10 + tabs_total_w + 10 + (is_dirty and (dirty_pill_w + 6) or 0) + right_core_w
    local use_overflow = (needed_for_inline > W)

    -- Draw Left Brand
    love.graphics.setFont(brand_font)
    UI.set_color(UI.theme.accent or UI.theme.text)
    love.graphics.print(brand_lbl, brand_x, compact and 11 or 10)
    UI.dotted_vline(sep_x, 6, H - 12)

    -- Draw Menus (inline OR crisp `[Menu ▾]` overflow button)
    Actions._menu_rects = {}
    love.graphics.setFont(f_xs)
    local x = menu_start_x
    if use_overflow then
        local is_open = (Actions.open_menu == "__overflow__")
        if UI.button("top_menu_overflow", overflow_lbl, x, 5, overflow_w, 26, { active = is_open, ghost = not is_open, font = f_xs, align = "center", tooltip = "Application Menus (File, Edit, View, Layer, Sequence, Effects, Animation, Help)" }) then
            Actions.open_menu = is_open and nil or "__overflow__"
        end
        Actions._menu_rects["__overflow__"] = { x = x, y = H, w = overflow_w }
        x = x + overflow_w + 6
    else
        for i, m in ipairs(Actions.MENUS) do
            local mw = menu_widths[i]
            local is_open = (Actions.open_menu == m.id)
            local hov = UI.in_rect(x, 4, mw, H - 8) and UI.active_id == nil
            if hov or is_open then
                UI.set_color(is_open and UI.theme.surface_active or UI.theme.surface_hi)
                love.graphics.rectangle("fill", x, 4, mw, H - 8)
            end
            if hov and UI.pressed then
                Actions.open_menu = is_open and nil or m.id
            elseif hov and Actions.open_menu ~= nil and Actions.open_menu ~= "__overflow__" and not is_open then
                Actions.open_menu = m.id
            end
            UI.set_color((hov or is_open) and UI.theme.text or UI.theme.text_dim)
            love.graphics.print(m.label, x + mpad, 11)
            Actions._menu_rects[m.id] = { x = x, y = H, w = mw }
            x = x + mw + 2
        end
        x = x + 4
    end

    -- Draw Right Priority Controls (anchored from right edge W)
    local rx = W - 6
    rx = rx - exp_w
    if UI.button("top_export_cta", exp_lbl, rx, 5, exp_w, 26, { primary = true, font = f_xs, align = "center", tooltip = "Deliver / Export (Ctrl+E)" }) then
        Actions.open_menu = nil
        dispatch("delivery.open")
    end

    rx = rx - 4 - cmd_w
    if UI.button("top_cmd_k", cmd_lbl, rx, 5, cmd_w, 26, { ghost = true, font = f_xs, align = "center", tooltip = "Command Palette (Ctrl+K)" }) then
        Actions.open_command_palette()
    end

    if off_lbl then
        rx = rx - 4 - off_w
        if UI.button("top_relink", off_lbl, rx, 5, off_w, 26, { danger = true, font = f_xs, align = "center", tooltip = "Relink Missing Media" }) then
            Actions.open_menu = nil
            dispatch("media.relink")
        end
    end

    if show_upd_btn and upd_lbl then
        rx = rx - 4 - upd_w
        local upd_tip = (upd_phase == "installed_restart_required")
            and "Update installed — click for restart details"
            or ("New release available: v" .. tostring(upd.latest_version or "?") .. " — click to review and install")
        if UI.button("top_update_cta", upd_lbl, rx, 5, upd_w, 26, { active = true, font = f_xs, align = "center", tooltip = upd_tip }) then
            Actions.open_menu = nil
            dispatch("updater.open")
        end
    end

    -- Place Workspace Tabs cleanly between left `x` and right `rx - dirty_reserve`
    local min_dirty_reserve = is_dirty and (dirty_pill_w + 8) or 4
    local avail_mid = (rx - min_dirty_reserve) - x
    local ideal_tx = math.floor((W - tabs_total_w) * 0.5) - 16
    local tx = math.max(x, math.min((rx - min_dirty_reserve) - tabs_total_w, ideal_tx))
    if avail_mid < tabs_total_w then
        tx = x
    end
    for i, t in ipairs(tabs) do
        local tw = tab_widths[i]
        local act = (state.workspace_tab == t.id)
        if UI.button("ws_" .. t.id, t.label, tx, 5, tw, 26, { active = act, font = f_xs, align = "center" }) then
            Actions.open_menu = nil
            dispatch("workspace." .. t.id)
        end
        tx = tx + tw + 2
    end

    -- Project Title + Explicit Unsaved `*` Dirty Badge (NEVER vanishes when dirty!)
    local gap_avail = rx - (tx + 6)
    if gap_avail >= 58 then
        local title = tostring(st.title or "Untitled")
        local suffix = is_dirty and " *" or ""
        love.graphics.setFont(f_xs)
        local max_title_w = gap_avail - 6 - (is_dirty and f_xs:getWidth(suffix) or 0)
        local shown = UI.truncate(f_xs, title, math.max(24, max_title_w)) .. suffix
        local sw = f_xs:getWidth(shown)
        UI.set_color(is_dirty and UI.theme.warn or UI.theme.text_dim)
        love.graphics.print(shown, rx - sw - 6, 11)
        if UI.in_rect(rx - sw - 8, 4, sw + 8, H - 8) then
            UI.set_tooltip(title .. (is_dirty and " (Unsaved changes — Ctrl+S to save)" or " (Saved)"))
        end
    elseif is_dirty then
        -- Explicit compact amber `*` dirty badge guaranteed never to overlap right controls
        local avail_bw = rx - (tx + 4)
        if avail_bw >= 12 then
            local bw = math.min(dirty_pill_w, avail_bw)
            local bx = math.min(rx - bw - 2, math.max(tx + 2, rx - bw - 4))
            UI.set_color(UI.theme.warn_bg)
            love.graphics.rectangle("fill", bx, 7, bw, 22)
            UI.solid_rect_outline(bx, 7, bw, 22, UI.theme.warn)
            love.graphics.setFont(f_xs)
            UI.set_color(UI.theme.warn)
            love.graphics.print("*", bx + math.floor((bw - f_xs:getWidth("*")) * 0.5), 11)
            if UI.in_rect(bx, 7, bw, 22) then
                UI.set_tooltip(tostring(st.title or "Untitled") .. " — Unsaved changes (Ctrl+S to save)")
            end
        end
    end

    return H
end

local function measure_menu_width(menu_obj)
    local f = UI.fonts.xs
    local max_w = 0
    for _, it in ipairs((menu_obj and menu_obj.items) or {}) do
        if not it.sep then
            local lw = f:getWidth(tostring(it.label or ""))
            local sw = (it.shortcut and it.shortcut ~= "") and (f:getWidth(it.shortcut) + 12) or 0
            local row_w = lw + sw + 24
            if row_w > max_w then max_w = row_w end
        end
    end
    return max_w
end

local function draw_menu_items_panel(menu_obj, mx, my, mw, W, H, dispatch)
    local row_h = 25
    local mh = 8
    for _, it in ipairs(menu_obj.items) do mh = mh + (it.sep and 9 or row_h) end
    mx = math.max(4, math.min(mx, W - mw - 4))
    my = math.max(4, math.min(my, H - mh - 4))

    UI.set_color(UI.theme.surface)
    love.graphics.rectangle("fill", mx, my, mw, mh)
    UI.solid_rect_outline(mx, my, mw, mh, UI.theme.border_solid)

    local iy = my + 4
    local clicked_inside = false
    for _, it in ipairs(menu_obj.items) do
        if it.sep then
            UI.dotted_hline(mx + 8, iy + 4, mw - 16)
            iy = iy + 9
        else
            local hov = UI.in_rect(mx + 2, iy, mw - 4, row_h)
            if hov then
                UI.set_color(UI.theme.surface_hi)
                love.graphics.rectangle("fill", mx + 2, iy, mw - 4, row_h)
            end
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(hov and UI.theme.text or UI.theme.text_dim)
            local sw = (it.shortcut and it.shortcut ~= "") and (UI.fonts.xs:getWidth(it.shortcut) + 12) or 0
            love.graphics.print(UI.truncate(UI.fonts.xs, it.label, math.max(0, mw - 20 - sw)), mx + 10, iy + 6)
            if it.shortcut and it.shortcut ~= "" then
                UI.set_color(UI.theme.text_muted)
                love.graphics.print(it.shortcut, mx + mw - UI.fonts.xs:getWidth(it.shortcut) - 10, iy + 6)
            end
            if hov and UI.pressed then
                clicked_inside = true
                Actions.open_menu = nil
                dispatch(it.id)
            end
            iy = iy + row_h
        end
    end
    return mx, my, mw, mh, clicked_inside
end

-- Draw dropdown menu or Command Palette overlay ON TOP of workspace content
function Actions.draw_overlays(W, H, state, dispatch)
    -- 1. Open dropdown menu (single menu OR `[Menu ▾]` 2-level overflow menu)
    if Actions.open_menu then
        if Actions.open_menu == "__overflow__" then
            local anchor = Actions._menu_rects and Actions._menu_rects["__overflow__"]
            local ox = anchor and anchor.x or 8
            local oy = anchor and anchor.y or 36
            local cat_w = 136
            local row_h = 25
            local cat_h = #Actions.MENUS * row_h + 8
            ox = math.max(4, math.min(ox, W - cat_w - 4))
            oy = math.max(4, math.min(oy, H - cat_h - 4))

            UI.register_scroll_region("menu_overflow_catch", 0, 0, W, H, 160, function() return true end)
            UI.set_color(UI.theme.surface)
            love.graphics.rectangle("fill", ox, oy, cat_w, cat_h)
            UI.solid_rect_outline(ox, oy, cat_w, cat_h, UI.theme.border_solid)

            local active_sub = nil
            local active_sub_y = oy
            local cy = oy + 4
            local clicked_cat = false
            for _, m in ipairs(Actions.MENUS) do
                local is_sub = (Actions.overflow_sub == m.id)
                local hov = UI.in_rect(ox + 2, cy, cat_w - 4, row_h)
                if hov then
                    Actions.overflow_sub = m.id
                    is_sub = true
                    if UI.pressed then clicked_cat = true end
                end
                if is_sub then
                    active_sub = m
                    active_sub_y = cy - 4
                    UI.set_color(UI.theme.surface_active)
                    love.graphics.rectangle("fill", ox + 2, cy, cat_w - 4, row_h)
                end
                love.graphics.setFont(UI.fonts.xs)
                UI.set_color(is_sub and UI.theme.text or UI.theme.text_dim)
                love.graphics.print(m.label, ox + 10, cy + 6)
                love.graphics.print("›", ox + cat_w - 16, cy + 6)
                cy = cy + row_h
            end

            local sub_clicked = false
            local smx, smy, smw, smh = 0, 0, 0, 0
            if active_sub then
                local measured_w = math.max(220, measure_menu_width(active_sub))
                smw = math.min(measured_w, math.max(140, W - (ox + cat_w) - 6))
                local preferred_x = ox + cat_w - 1
                smx, smy, smw, smh, sub_clicked = draw_menu_items_panel(active_sub, preferred_x, active_sub_y, smw, W, H, dispatch)
            end

            if UI.pressed and not clicked_cat and not sub_clicked
                and not UI.in_rect(ox, oy, cat_w, cat_h)
                and not UI.in_rect(smx, smy, smw, smh)
                and not UI.in_rect(0, 0, W, 36)
            then
                Actions.open_menu = nil
            end
        else
            local menu_obj = nil
            for _, m in ipairs(Actions.MENUS) do
                if m.id == Actions.open_menu then menu_obj = m; break end
            end
            local anchor = Actions._menu_rects and Actions._menu_rects[Actions.open_menu]
            if menu_obj and anchor then
                UI.register_scroll_region("menu_dropdown_catch", 0, 0, W, H, 160, function() return true end)
                local measured_w = measure_menu_width(menu_obj)
                local target_mw = math.min(math.max(268, measured_w), math.max(176, W - 8))
                local mx, my, mw, mh, clicked_inside = draw_menu_items_panel(menu_obj, anchor.x, anchor.y, target_mw, W, H, dispatch)
                if UI.pressed and not clicked_inside and not UI.in_rect(mx, my, mw, mh) and not UI.in_rect(0, 0, W, 36) then
                    Actions.open_menu = nil
                end
            end
        end
    end

    -- 2. Command Palette Modal (`Ctrl+K`)
    if Actions.palette_open then
        love.graphics.setColor(0, 0, 0, 0.55)
        love.graphics.rectangle("fill", 0, 0, W, H)
        UI.register_scroll_region("cmd_palette_backdrop", 0, 0, W, H, 140, function() return true end)

        local pw = math.min(540, math.max(280, W - 32))
        local ph = math.min(410, math.max(200, H - 64))
        local px = math.floor((W - pw) * 0.5)
        local py = math.max(44, math.floor((H - ph) * 0.24))
        py = math.min(py, math.max(4, H - ph - 4))

        UI.set_color(UI.theme.bg)
        love.graphics.rectangle("fill", px, py, pw, ph)
        UI.solid_rect_outline(px, py, pw, ph, UI.theme.border_solid)

        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_dim)
        love.graphics.print(UI.truncate(UI.fonts.xs, "COMMAND PALETTE  (Enter to run · Esc to close)", pw - 24), px + 12, py + 10)

        local _, cleared = UI.text_box("cmd_palette_search", Actions.palette_query, "Type a command, workspace, or effect…", px + 12, py + 28, pw - 24, 28, {
            on_change = function(nv)
                Actions.palette_query = nv
                Actions.palette_sel = 1
                Actions.palette_scroll = 0
            end,
        })
        if cleared then
            Actions.palette_query = ""
            Actions.palette_sel = 1
            Actions.palette_scroll = 0
        end

        local list = Actions.filtered_commands(Actions.palette_query)
        Actions.palette_sel = math.max(1, math.min(math.max(1, #list), Actions.palette_sel))

        local list_x = px + 8
        local list_y = py + 62
        local list_w = pw - 16
        local list_h = math.max(60, ph - 70)
        local row_h = 28

        -- Ensure keyboard selection stays scrolled into view
        local sel_top = (Actions.palette_sel - 1) * row_h
        if sel_top < (Actions.palette_scroll or 0) then
            Actions.palette_scroll = sel_top
        elseif sel_top + row_h > (Actions.palette_scroll or 0) + list_h then
            Actions.palette_scroll = sel_top + row_h - list_h
        end

        UI.register_scroll_region("cmd_palette_list", list_x, list_y, list_w, list_h, 150, function(dy)
            Actions.palette_scroll = math.max(0, math.min(Actions._palette_max_scroll or 0, (Actions.palette_scroll or 0) - dy * 36))
            return true
        end)

        UI.push_clip(list_x, list_y, list_w, list_h)
        local inner_w = list_w - 10
        local ly = list_y - (Actions.palette_scroll or 0)

        if #list == 0 then
            love.graphics.setFont(UI.fonts.sm)
            UI.set_color(UI.theme.text_muted)
            love.graphics.print("No matching commands.", list_x + 8, list_y + 10)
        else
            for i, cmd in ipairs(list) do
                if ly + row_h >= list_y and ly <= list_y + list_h then
                    local is_sel = (i == Actions.palette_sel)
                    local hov = UI.in_rect(list_x + 2, ly, inner_w, 26)
                    if hov then Actions.palette_sel = i end
                    if is_sel or hov then
                        UI.set_color(is_sel and UI.theme.surface_active or UI.theme.surface_hi)
                        love.graphics.rectangle("fill", list_x + 2, ly, inner_w, 26)
                    end
                    love.graphics.setFont(UI.fonts.xs)
                    UI.set_color(UI.theme.text_muted)
                    love.graphics.print("[" .. cmd.category .. "]", list_x + 8, ly + 6)
                    local sw = (cmd.shortcut ~= "") and (UI.fonts.xs:getWidth(cmd.shortcut) + 12) or 0
                    UI.set_color(UI.theme.text)
                    love.graphics.print(UI.truncate(UI.fonts.xs, cmd.label, math.max(0, inner_w - 104 - sw)), list_x + 96, ly + 6)
                    if cmd.shortcut ~= "" then
                        UI.set_color(UI.theme.text_dim)
                        love.graphics.print(cmd.shortcut, list_x + inner_w - UI.fonts.xs:getWidth(cmd.shortcut) - 6, ly + 6)
                    end
                    if hov and UI.pressed then
                        UI.pop_clip()
                        Actions.close_command_palette()
                        dispatch(cmd.id)
                        return true
                    end
                end
                ly = ly + row_h
            end
        end

        local content_h = #list * row_h + 4
        UI.pop_clip()

        Actions._palette_max_scroll = math.max(0, content_h - list_h)
        local ns = UI.draw_scrollbar("cmd_palette_sb", list_x, list_y, list_w, list_h, Actions.palette_scroll, content_h)
        Actions.palette_scroll = math.max(0, math.min(Actions._palette_max_scroll, ns))

        if UI.pressed and not UI.in_rect(px, py, pw, ph) then
            Actions.close_command_palette()
        end
        return true
    end
    return false
end

function Actions.handle_palette_key(key, dispatch)
    if not Actions.palette_open then return false end
    if key == "escape" then
        Actions.close_command_palette()
        return true
    elseif key == "up" then
        Actions.palette_sel = math.max(1, Actions.palette_sel - 1)
        return true
    elseif key == "down" then
        local n = math.max(1, #Actions.filtered_commands(Actions.palette_query))
        Actions.palette_sel = math.min(n, Actions.palette_sel + 1)
        return true
    elseif key == "return" or key == "kpenter" then
        local list = Actions.filtered_commands(Actions.palette_query)
        local cmd = list[Actions.palette_sel]
        Actions.close_command_palette()
        if cmd then dispatch(cmd.id) end
        return true
    else
        local nq, handled = UI.text_edit_key("cmd_palette_search", Actions.palette_query, key)
        if nq ~= Actions.palette_query then
            Actions.palette_query = nq
            Actions.palette_sel = 1
            Actions.palette_scroll = 0
        end
        if handled then return true end
    end
    return true
end

function Actions.handle_palette_text(t)
    if not Actions.palette_open then return false end
    Actions.palette_query = UI.text_edit_insert("cmd_palette_search", Actions.palette_query, t)
    Actions.palette_sel = 1
    Actions.palette_scroll = 0
    return true
end

return Actions
