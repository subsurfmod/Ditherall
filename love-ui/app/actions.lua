-- Central Action Registry, Top Menu Bar, Shortcut Profiles & Command Palette (Ctrl+K)
-- Studio Redesign Part I §5 & §10 (ST-08, ST-10, UI-01)
local UI = require("lib.ui")

local Actions = {}

Actions.palette_open = false
Actions.palette_query = ""
Actions.palette_sel = 1
Actions.open_menu = nil -- nil | "file" | "edit" | "view" | "layer" | "sequence" | "effects" | "animation" | "help"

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
            { id = "nle.add_track",        label = "Add Video Track",       shortcut = "" },
            { id = "nle.split",            label = "Split Clip at Playhead",shortcut = "S" },
            { id = "nle.unlink",           label = "Unlink Selected A/V",   shortcut = "" },
        },
    },
    {
        id = "effects", label = "Effects", items = {
            { id = "fx.add_dither",        label = "Add Dither Engine Pass",     shortcut = "" },
            { id = "fx.add_spectral",      label = "Add Spectral Phosphor Pass", shortcut = "" },
            { id = "fx.add_rutt_etra",     label = "Add Rutt/Etra Scanlines",    shortcut = "" },
            { id = "fx.add_crt",           label = "Add CRT Scanlines",          shortcut = "" },
            { id = "fx.add_bloom",         label = "Add Halation / Bloom",       shortcut = "" },
            { id = "fx.add_grain",         label = "Add Film Grain",             shortcut = "" },
            { id = "fx.add_grade",         label = "Add Color Grade",            shortcut = "" },
        },
    },
    {
        id = "animation", label = "Animation", items = {
            { id = "comp.animate_artwork", label = "Animate Artwork (5s Loop)…", shortcut = "" },
            { id = "motion.validate_loop", label = "Validate Seamless Loop",     shortcut = "" },
            { id = "motion.preset_phosphor",label = "Apply Traveling Phosphor",  shortcut = "" },
            { id = "motion.preset_rutt",   label = "Apply Scanline Travel",      shortcut = "" },
            { id = "motion.preset_crt",    label = "Apply CRT Roll",             shortcut = "" },
        },
    },
    {
        id = "help", label = "Help", items = {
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
    Actions.open_menu = nil
    UI.focused_input_id = "cmd_palette_search"
end

function Actions.close_command_palette()
    Actions.palette_open = false
    if UI.focused_input_id == "cmd_palette_search" then
        UI.focused_input_id = nil
    end
end

-- Draw top menu bar + workspace tabs + dirty title + ONE unified [Export...] CTA
-- Returns menu_bar_height (36px), and invokes `dispatch(action_id)` on clicks.
function Actions.draw_topbar(W, state, dispatch)
    local H = 36
    local compact = (W < 1020)
    UI.set_color(UI.theme.surface)
    love.graphics.rectangle("fill", 0, 0, W, H)
    UI.dotted_hline(0, H - 1, W)

    local x = 8
    -- Brand mark (compacts cleanly at 150%/200% UI scale so controls never clip — S04-014!)
    love.graphics.setFont(compact and UI.fonts.xs or UI.fonts.sm)
    UI.set_color(UI.theme.accent or UI.theme.text)
    local brand = compact and "UND" or "UNDITHERED"
    love.graphics.print(brand, x, compact and 11 or 10)
    x = x + love.graphics.getFont():getWidth(brand) + (compact and 6 or 10)
    UI.dotted_vline(x, 6, H - 12)
    x = x + (compact and 4 or 6)

    -- Classic desktop menu bar triggers (File, Edit, View, Layer, Sequence, Effects, Animation, Help)
    Actions._menu_rects = {}
    love.graphics.setFont(UI.fonts.xs)
    local mpad = compact and 4 or 6
    local SHORT_MENU = { Sequence = "Seq", Effects = "FX", Animation = "Anim" }
    for _, m in ipairs(Actions.MENUS) do
        local mlbl = (W < 920) and (SHORT_MENU[m.label] or m.label) or m.label
        local mw = UI.fonts.xs:getWidth(mlbl) + mpad * 2
        local is_open = (Actions.open_menu == m.id)
        local hov = UI.in_rect(x, 4, mw, H - 8) and UI.active_id == nil
        if hov or is_open then
            UI.set_color(is_open and UI.theme.surface_active or UI.theme.surface_hi)
            love.graphics.rectangle("fill", x, 4, mw, H - 8)
        end
        if hov and UI.pressed then
            Actions.open_menu = is_open and nil or m.id
        elseif hov and Actions.open_menu ~= nil and not is_open then
            Actions.open_menu = m.id
        end
        UI.set_color((hov or is_open) and UI.theme.text or UI.theme.text_dim)
        love.graphics.print(mlbl, x + mpad, 11)
        Actions._menu_rects[m.id] = { x = x, y = H, w = mw }
        x = x + mw + (compact and 1 or 2)
    end

    -- Top-level workspace switcher: HOME | IMAGE | VIDEO | PRESETS (Animation integrated inside Video — A25!)
    local tabs = {
        { id = "home",       label = "HOME" },
        { id = "image",      label = "IMAGE" },
        { id = "video",      label = "VIDEO" },
        { id = "preset_lab", label = "PRESETS" },
    }
    local tpad = compact and 10 or 16
    local tab_total_w = 0
    for _, t in ipairs(tabs) do tab_total_w = tab_total_w + UI.fonts.xs:getWidth(t.label) + tpad + 2 end
    local right_reserve = compact and 126 or 170
    local ideal_tx = math.floor((W - tab_total_w) * 0.5) - 20
    local tx = math.max(x + 6, math.min(W - right_reserve - tab_total_w, ideal_tx))
    for _, t in ipairs(tabs) do
        local tw = UI.fonts.xs:getWidth(t.label) + tpad
        local act = (state.workspace_tab == t.id)
        if UI.button("ws_" .. t.id, t.label, tx, 5, tw, 26, { active = act, font = UI.fonts.xs, align = "center" }) then
            Actions.open_menu = nil
            dispatch("workspace." .. t.id)
        end
        tx = tx + tw + 2
    end

    -- Right side: Project title + dirty dot + Missing Media badge + [Cmd K] + ONE [Export...] CTA
    local rx = W - 6
    local exp_w = compact and 68 or 96
    rx = rx - exp_w
    if UI.button("top_export_cta", compact and "Export" or "Export…", rx, 5, exp_w, 26, { primary = true, font = UI.fonts.xs, align = "center" }) then
        Actions.open_menu = nil
        dispatch("delivery.open")
    end

    local cmd_w = compact and 42 or 58
    rx = rx - 4 - cmd_w
    if UI.button("top_cmd_k", compact and "^K" or "Ctrl+K", rx, 5, cmd_w, 26, { ghost = true, font = UI.fonts.xs, align = "center" }) then
        Actions.open_command_palette()
    end

    if state.status and (state.status.missing_media_count or 0) > 0 then
        local m_lbl = "!" .. tostring(state.status.missing_media_count) .. (compact and "" or " Offline")
        local mw = UI.fonts.xs:getWidth(m_lbl) + 12
        rx = rx - 4 - mw
        if UI.button("top_relink", m_lbl, rx, 5, mw, 26, { danger = true, font = UI.fonts.xs, align = "center" }) then
            dispatch("media.relink")
        end
    end

    -- Project title & dirty marker (`*`) in remaining center-right gap (hidden gracefully when tight)
    local title_avail = rx - (tx + 10)
    if title_avail > 64 then
        local t_str = (state.status and state.status.title or "Untitled")
        if state.status and state.status.dirty then t_str = t_str .. " *" end
        love.graphics.setFont(UI.fonts.xs)
        local shown = UI.truncate(UI.fonts.xs, t_str, title_avail - 6)
        local sw = UI.fonts.xs:getWidth(shown)
        UI.set_color((state.status and state.status.dirty) and UI.theme.warn or UI.theme.text_dim)
        love.graphics.print(shown, rx - sw - 8, 11)
    end

    return H
end

-- Draw dropdown menu or Command Palette overlay ON TOP of workspace content (call last in love.draw!)
function Actions.draw_overlays(W, H, state, dispatch)
    -- 1. Open dropdown menu
    if Actions.open_menu then
        local menu_obj = nil
        for _, m in ipairs(Actions.MENUS) do
            if m.id == Actions.open_menu then menu_obj = m; break end
        end
        local anchor = Actions._menu_rects and Actions._menu_rects[Actions.open_menu]
        if menu_obj and anchor then
            local mw = 264
            local row_h = 26
            local mh = 8
            for _, it in ipairs(menu_obj.items) do mh = mh + (it.sep and 9 or row_h) end
            local mx = math.min(anchor.x, W - mw - 6)
            local my = anchor.y
            UI.set_color(UI.theme.surface)
            love.graphics.rectangle("fill", mx, my, mw, mh)
            UI.solid_rect_outline(mx, my, mw, mh, UI.theme.border_solid)

            local iy = my + 4
            local clicked_inside = false
            for idx, it in ipairs(menu_obj.items) do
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
                    love.graphics.print(it.label, mx + 10, iy + 6)
                    if it.shortcut and it.shortcut ~= "" then
                        local sw = UI.fonts.xs:getWidth(it.shortcut)
                        UI.set_color(UI.theme.text_muted)
                        love.graphics.print(it.shortcut, mx + mw - sw - 10, iy + 6)
                    end
                    if hov and UI.pressed then
                        clicked_inside = true
                        Actions.open_menu = nil
                        dispatch(it.id)
                    end
                    iy = iy + row_h
                end
            end
            if UI.pressed and not clicked_inside and not UI.in_rect(0, 0, W, 36) then
                Actions.open_menu = nil
            end
        end
    end

    -- 2. Command Palette Modal (`Ctrl+K`)
    if Actions.palette_open then
        love.graphics.setColor(0, 0, 0, 0.55)
        love.graphics.rectangle("fill", 0, 0, W, H)

        local pw = math.min(540, W - 40)
        local ph = math.min(410, H - 80)
        local px = math.floor((W - pw) * 0.5)
        local py = math.max(54, math.floor((H - ph) * 0.25))

        UI.set_color(UI.theme.bg)
        love.graphics.rectangle("fill", px, py, pw, ph)
        UI.solid_rect_outline(px, py, pw, ph, UI.theme.border_solid)

        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_dim)
        love.graphics.print("COMMAND PALETTE  (Enter to run · Esc to close)", px + 12, py + 10)

        UI.text_box("cmd_palette_search", Actions.palette_query, "Type a command, workspace, or effect…", px + 12, py + 28, pw - 24, 28)

        local list = Actions.filtered_commands(Actions.palette_query)
        Actions.palette_sel = math.max(1, math.min(math.max(1, #list), Actions.palette_sel))

        local ly = py + 64
        local max_rows = math.floor((ph - 74) / 28)
        for i = 1, math.min(#list, max_rows) do
            local cmd = list[i]
            local is_sel = (i == Actions.palette_sel)
            local hov = UI.in_rect(px + 10, ly, pw - 20, 26)
            if hov then Actions.palette_sel = i end
            if is_sel or hov then
                UI.set_color(is_sel and UI.theme.surface_active or UI.theme.surface_hi)
                love.graphics.rectangle("fill", px + 10, ly, pw - 20, 26)
            end
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.text_muted)
            love.graphics.print("[" .. cmd.category .. "]", px + 16, ly + 6)
            UI.set_color(UI.theme.text)
            love.graphics.print(cmd.label, px + 104, ly + 6)
            if cmd.shortcut ~= "" then
                local sw = UI.fonts.xs:getWidth(cmd.shortcut)
                UI.set_color(UI.theme.text_dim)
                love.graphics.print(cmd.shortcut, px + pw - sw - 18, ly + 6)
            end
            if hov and UI.pressed then
                Actions.close_command_palette()
                dispatch(cmd.id)
                return true
            end
            ly = ly + 28
        end

        if #list == 0 then
            love.graphics.setFont(UI.fonts.sm)
            UI.set_color(UI.theme.text_muted)
            love.graphics.print("No matching commands.", px + 16, ly + 10)
        end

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
    elseif key == "backspace" then
        Actions.palette_query = UI.utf8_pop(Actions.palette_query)
        Actions.palette_sel = 1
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
    end
    return true
end

function Actions.handle_palette_text(t)
    if not Actions.palette_open then return false end
    Actions.palette_query = Actions.palette_query .. t
    Actions.palette_sel = 1
    return true
end

return Actions
